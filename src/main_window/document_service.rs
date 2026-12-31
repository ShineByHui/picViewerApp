use super::{MainWindow, PRELOAD_ADJACENT_BUDGET, PRELOAD_EXTENDED_BUDGET, full_res_still_paints};
use crate::app_state::AppState;
use crate::folder::Folder;
use crate::image_document::{ColorSpaceMode, ImageDocument, ImageMeta};
use crate::settings::Settings;
use futures::channel::oneshot;
use gpui_kit::{Context, Priority};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::decode_jobs::JobStart;
use crate::document_cache::{CachePin, SharedDocumentCache};
use crate::preload::preload_offsets;

pub(super) use crate::decode_jobs::{LoadKey, LoadPurpose, LoadResult};

// The probe exists only for the duration of a preload decision.
#[allow(clippy::large_enum_variant)]
pub(super) enum PreloadProbe {
    Decode(Option<ImageMeta>),
    Skip,
}

/// Process-wide cap for decoded-image caches. A single window may use its own
/// mode budget, but N windows must not multiply that into unbounded memory.
///
/// Capped at a quarter of physical memory so a 4–8 GB machine does not let the
/// extended budget push the process into swap. Probed once: the value cannot
/// change while the app runs, and `trim_cache` is a per-insert hot path.
fn global_cache_budget() -> u64 {
    static BUDGET: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *BUDGET.get_or_init(|| {
        let cap = PRELOAD_EXTENDED_BUDGET;
        crate::platform::current()
            .total_memory()
            .map(|total| cap.min(total / 4))
            .unwrap_or(cap)
    })
}
/// Small-image entries a single window's budget may keep, matching the old
/// per-window cache bound.
const CACHE_ENTRIES_PER_WINDOW: usize = 32;

pub(super) fn preload_budget(mode: i32) -> u64 {
    match mode {
        0 => 0,
        2 => PRELOAD_EXTENDED_BUDGET,
        _ => PRELOAD_ADJACENT_BUDGET,
    }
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
    pub(super) preload_mode: i32,
    /// Set when a slideshow stops: drop this window's preloaded entries and
    /// discard results from preload decodes that were already running. The
    /// next navigation schedules preload normally and clears the flag.
    pub(super) preload_suppressed: bool,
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
        cx.global::<AppState>()
            .services
            .decode_jobs
            .preloads_in_flight()
    }

    pub(super) fn has_load_job(&self, path: &Path, cx: &Context<MainWindow>) -> bool {
        cx.global::<AppState>()
            .services
            .decode_jobs
            .has_preload_work(path)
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
        let (document, key, pins) = self
            .cache
            .borrow_mut()
            .take_matching(self.owner, path, rotation, mode)?;
        self.pending_key = Some(key);
        self.pending_pin = Some(CachePin::new(pins));
        Some(document)
    }

    pub(super) fn remove_cached(&mut self, path: &Path) {
        self.cache.borrow_mut().remove_unpinned_path(path);
    }

    /// Drop this window's cached neighbours; entries preloaded by other
    /// windows stay available to them.
    pub(super) fn clear_cache(&mut self) {
        self.cache.borrow_mut().clear_owner(self.owner);
    }

    /// After a slideshow stop, drop and release again once this window's last
    /// in-flight probe/decode has drained. Preload results that land after the
    /// stop are not cached (`preload_suppressed`), so this clears whatever the
    /// first pass could not release yet.
    pub(super) fn release_if_suppressed_and_idle(&mut self, cx: &mut Context<MainWindow>) {
        if !self.preload_suppressed
            || cx
                .global::<AppState>()
                .services
                .decode_jobs
                .owner_has_work(self.owner)
        {
            return;
        }
        self.clear_cache();
    }

    /// Install the displayed document. A cache pin means the shared cache
    /// already counts these bytes, so `current_bytes` stays zero.
    pub(super) fn set_current_document(&mut self, document: &ImageDocument, pin: Option<CachePin>) {
        let bytes = if pin.is_some() {
            0
        } else {
            document.memory_estimate()
        };
        let previous = std::mem::replace(&mut self.current_bytes, bytes);
        self.current_pin = pin;
        self.cache.borrow_mut().adjust_external(previous, bytes);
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
            self.cache.borrow_mut().remove(&key);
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
        let current = std::mem::replace(&mut self.current_bytes, 0);
        let backup = std::mem::replace(&mut self.backup_bytes, 0);
        self.cache
            .borrow_mut()
            .adjust_external(current.saturating_add(backup), 0);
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
        self.cache.borrow_mut().adjust_external(previous, bytes);
    }

    fn insert_cache_entry(
        &mut self,
        document: ImageDocument,
        rotation: u16,
        current_path: Option<&Path>,
        pin: bool,
    ) -> Option<CachePin> {
        let path = document.origin.file_path().map(Path::to_path_buf)?;
        if self.cache_budget == 0
            || current_path == Some(path.as_path())
            || !self.cache_accepts(&document)
        {
            return None;
        }
        let (_, _, pins) = self
            .cache
            .borrow_mut()
            .insert(self.owner, path, rotation, document, pin)?;
        self.trim_cache();
        pin.then(|| CachePin::new(pins))
    }

    pub(super) fn insert_cache(
        &mut self,
        document: ImageDocument,
        rotation: u16,
        current_path: Option<&Path>,
    ) {
        self.insert_cache_entry(document, rotation, current_path, false);
    }

    /// Insert the displayed document pinned, so other windows can reuse it and
    /// the LRU cannot evict it. Returns None when the cache does not take it.
    pub(super) fn insert_current_cache(
        &mut self,
        document: &ImageDocument,
        rotation: u16,
    ) -> Option<CachePin> {
        // A fresh decode replaces the same path/rotation/mode entry; other
        // rotations pinned by other windows stay available.
        self.insert_cache_entry(document.clone(), rotation, None, true)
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
        if !crate::logging::enabled(crate::logging::Level::Debug) {
            return;
        }
        // RSS is what the OS actually charges the process; comparing it with
        // the tracked bytes tells allocator retention apart from a leak.
        let rss_mib = crate::platform::current()
            .process_resident_bytes()
            .map(|bytes| bytes as f64 / 1_048_576.0)
            .unwrap_or(-1.0);
        let (entries, cache_bytes, total_bytes) = {
            let cache = self.cache.borrow();
            (cache.len(), cache.bytes(), cache.total_bytes())
        };
        crate::log_debug!(
            "cache [{}]: {} entries, {:.1} MiB cached + {:.1} MiB current + {:.1} MiB backup; {} live frame(s), {:.1} MiB global, {:.0} MiB budget; {} full-res still paint(s); RSS {:.1} MiB",
            event,
            entries,
            cache_bytes as f64 / 1_048_576.0,
            self.current_bytes as f64 / 1_048_576.0,
            self.backup_bytes as f64 / 1_048_576.0,
            crate::frame_bridge::live_frame_count(),
            total_bytes as f64 / 1_048_576.0,
            self.cache_budget as f64 / 1_048_576.0,
            full_res_still_paints(),
            rss_mib,
        );
        #[cfg(all(target_os = "linux", debug_assertions))]
        crate::frame_bridge::log_memory_map_summary();
    }

    /// Trim this window's share, then the process-wide LRU. The displayed and
    /// proxy bytes of every window are part of the global budget, so the cache
    /// limit is reduced by whatever they already hold.
    pub(super) fn trim_cache(&mut self) {
        let (cache_bytes, total_bytes) = {
            let cache = self.cache.borrow();
            (cache.bytes(), cache.total_bytes())
        };
        let other_bytes = total_bytes.saturating_sub(cache_bytes);
        let global_limit = global_cache_budget().saturating_sub(other_bytes);
        self.cache.borrow_mut().trim(
            self.owner,
            self.cache_budget,
            CACHE_ENTRIES_PER_WINDOW,
            global_limit,
        );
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
        let start = cx
            .global_mut::<AppState>()
            .services
            .decode_jobs
            .start_or_join(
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
            .services
            .decode_jobs
            .begin_probe(&path, self.owner)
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
                let services = &mut cx.global_mut::<AppState>().services;
                services.decode_jobs.finish_probe(&path);
                services.preload.record_probe(elapsed);
            });
            let _ = this.update(cx, |this, cx| {
                // A slideshow stopped while this probe ran: do not start a
                // decode that would refill the cache we just cleared.
                if this.service.preload_suppressed {
                    this.service.release_if_suppressed_and_idle(cx);
                    return;
                }
                let PreloadProbe::Decode(meta) = probe else {
                    return;
                };
                if this.service.cache_budget == 0
                    || this.service.cache.borrow().contains_path(&path)
                {
                    return;
                }
                cx.global_mut::<AppState>()
                    .services
                    .decode_jobs
                    .begin_decode(&path);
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
        // A new navigation ends the post-slideshow hold and resumes preloading.
        self.preload_suppressed = false;
        let distance = if settings.preloading_mode >= 2 { 4 } else { 1 };
        // The folder scan already sampled whether this directory is remote;
        // reusing it keeps the UI thread out of `is_network_path`.
        let network = folder.is_network();
        let plan = cx
            .global_mut::<AppState>()
            .services
            .preload
            .plan(network, distance);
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
fn finish_load_job(cx: &mut gpui_kit::App, key: LoadKey, result: LoadResult, elapsed: Duration) {
    let Some(job) = cx
        .global_mut::<AppState>()
        .services
        .decode_jobs
        .complete(&key)
    else {
        return;
    };
    let owner = job.owner;
    if job.cache_result {
        cx.global_mut::<AppState>()
            .services
            .preload
            .record_decode(elapsed);
        let current_mode =
            ColorSpaceMode::from_setting(cx.global::<AppState>().settings().color_space_conversion);
        if job.mode == current_mode
            && let Ok(document) = &result
        {
            // The window that started the job may have closed. Fall back to
            // another live window only when someone is actually waiting for
            // the result; a preload nobody joined must not push pixels into an
            // unrelated window's cache.
            let views = cx.global::<AppState>().windows.main_windows.clone();
            let mut ordered: Vec<_> = views
                .iter()
                .filter(|view| view.entity_id().as_u64() == owner)
                .cloned()
                .collect();
            if !job.waiters.is_empty() {
                ordered.extend(
                    views
                        .into_iter()
                        .filter(|view| view.entity_id().as_u64() != owner),
                );
            }
            for view in ordered {
                let inserted = view
                    .downgrade()
                    .update(cx, |window, _cx| {
                        if window.service.cache_budget == 0 || window.service.preload_suppressed {
                            return false;
                        }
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
    // The last decode started before a slideshow stop has drained; release the
    // cleared cache again and hand its free pages back to the OS now.
    let views = cx.global::<AppState>().windows.main_windows.clone();
    if let Some(view) = views.iter().find(|view| view.entity_id().as_u64() == owner) {
        let _ = view.downgrade().update(cx, |window, cx| {
            window.service.release_if_suppressed_and_idle(cx);
        });
    }
}

impl Drop for DocumentService {
    fn drop(&mut self) {
        // Cached entries belong to the process-wide cache and stay available
        // to other windows; only this window's displayed/proxy bytes go away.
        // Drop this window's claims so its per-owner budget cannot keep
        // counting bytes after the entity is gone. The pixels themselves stay
        // cached for reuse and are released by the global LRU.
        if let Ok(mut cache) = self.cache.try_borrow_mut() {
            cache.adjust_external(self.current_bytes.saturating_add(self.backup_bytes), 0);
            cache.detach_owner(self.owner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};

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
        let _ = service.cache.borrow_mut().insert(
            service.owner,
            path.clone(),
            0,
            document.clone(),
            false,
        );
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
            .take_matching(service.owner, &path, 0, fresh.color_mode)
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

    #[test]
    fn displayed_document_bytes_count_in_the_global_total() {
        let (_, document) = demo_document();
        let bytes = document.memory_estimate();
        let mut service = DocumentService::default();

        service.set_current_document(&document, None);
        assert_eq!(service.cache.borrow().bytes(), 0);
        assert_eq!(service.cache.borrow().total_bytes(), bytes);

        // Reinstalling the same document replaces its bytes, not adds them.
        service.set_current_document(&document, None);
        assert_eq!(service.cache.borrow().total_bytes(), bytes);

        service.clear_current_and_backup();
        assert_eq!(service.cache.borrow().total_bytes(), 0);
    }
}
