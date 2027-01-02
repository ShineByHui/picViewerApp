//! Thumbnail surface plumbing shared by the sidebar strip and the guide page.
//!
//! Both surfaces walk a list of paths, keep the shared [`ThumbnailCache`] fed,
//! and trust cached tiles between revalidation ticks. Only the selection policy
//! differs: the sidebar mirrors a live directory listing and drops tiles whose
//! file vanished, while the guide page shows history and keeps the last tile.
//!
//! No surface may `stat` on the UI thread: a burst of lookups on a slow (or
//! misdetected) network share is what used to freeze scrolling into a new range
//! and every revalidation tick. New or stale tiles are validated by one
//! background batch ([`MainWindow::spawn_thumb_stats`]) and only then handed to
//! [`MainWindow::pump_thumbnail_at`], which starts the decode.

use super::{MainWindow, release_images};
use crate::image_document::ColorSpaceMode;
use crate::thumbnail_cache::{ThumbKey, ThumbOwner, ThumbnailCache, decode_cover};
use gpui_kit::{Context, Priority, RenderImage, Task};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// mtime recorded in the in-memory cache for a guide-page tile served by the
/// path-keyed network disk cache. The entry does not know (and must not stat
/// the share to learn) when the file changed; the five-day disk entry owns
/// staleness.
const NETWORK_TILE_MTIME: SystemTime = SystemTime::UNIX_EPOCH;

/// How often cached tiles are re-checked against the filesystem. Between ticks
/// (and while the window is inactive) a cache hit needs no `stat`, so the
/// steady state does no disk I/O at all.
pub(super) const REVALIDATE_INTERVAL: Duration = Duration::from_secs(2);

/// Whether cached tile mtimes should be checked against the filesystem again.
///
/// Cache hits are trusted between ticks: a steady viewer, a slideshow or an
/// animation playing at 60 fps otherwise issues one `stat` per visible tile per
/// frame, which on SMB/NFS can stall the whole window.
pub(super) fn revalidation_due(focus_gained: bool, last: Option<Instant>, now: Instant) -> bool {
    focus_gained
        || last.is_none_or(|checked| now.saturating_duration_since(checked) >= REVALIDATE_INTERVAL)
}

/// What a surface does when the file behind a tile has disappeared.
#[derive(Clone, Copy)]
pub(super) enum MissingTile {
    /// Drop the tile and remember the failure (live directory listing).
    Drop,
    /// Keep the last decoded tile (history list).
    Keep,
}

/// Which thumbnail surface owns an in-flight validation batch.
///
/// Each surface keeps its own [`ThumbBatch`] so the sidebar mirroring a live
/// listing cannot discard the guide page's history checks (and vice versa).
#[derive(Clone, Copy)]
pub(super) enum ThumbSurface {
    Sidebar,
    Gallery,
    Guide,
    Culling,
}

impl ThumbSurface {
    /// Lower-case name used in debug logs.
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Sidebar => "sidebar",
            Self::Gallery => "gallery",
            Self::Guide => "guide",
            Self::Culling => "culling",
        }
    }
}

/// What a surface wants from every tile it feeds the cache, independent of the
/// tile's key and mtime.
///
/// Grouping them keeps the pump entry point readable: threading six positional
/// values through every caller is how the wrong `device`/`thumb_pixels` pair
/// silently ends up in a decode budget.
#[derive(Clone, Copy)]
pub(super) struct ThumbRequest {
    pub(super) owner: ThumbOwner,
    pub(super) mode: ColorSpaceMode,
    pub(super) thumb_pixels: u64,
    pub(super) device: u32,
    pub(super) missing: MissingTile,
}

impl ThumbRequest {
    pub(super) fn new(
        owner: ThumbOwner,
        mode: ColorSpaceMode,
        thumb_pixels: u64,
        device: u32,
        missing: MissingTile,
    ) -> Self {
        Self {
            owner,
            mode,
            thumb_pixels,
            device,
            missing,
        }
    }
}

/// The background mtime checks for one surface: at most one batch in flight,
/// and a completion that belongs to a newer batch is discarded.
#[derive(Default)]
pub(super) struct ThumbBatch {
    task: Option<Task<()>>,
    generation: u64,
}

impl ThumbBatch {
    /// Drop the in-flight batch (cancelling it) so its results are ignored.
    pub(super) fn reset(&mut self) {
        self.task = None;
        self.generation = self.generation.wrapping_add(1);
    }
}

impl MainWindow {
    fn thumb_batch(&mut self, surface: ThumbSurface) -> &mut ThumbBatch {
        match surface {
            ThumbSurface::Sidebar => &mut self.sidebar.strip.batch,
            ThumbSurface::Gallery => &mut self.gallery.strip.batch,
            ThumbSurface::Guide => &mut self.empty_state.strip.batch,
            ThumbSurface::Culling => &mut self.culling.thumbs_batch,
        }
    }

    /// `stat` `paths` on the background executor, then run `on_stats` on the app
    /// thread with the results and the batch duration.
    ///
    /// One batch per surface: a request that arrives while one is running is
    /// dropped and retried by the next frame, so scrolling cannot queue an
    /// unbounded pile of lookups. `on_stats` decides which tiles are still
    /// wanted and hands surviving mtimes to [`Self::pump_thumbnail_at`].
    pub(super) fn spawn_thumb_stats(
        &mut self,
        surface: ThumbSurface,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
        on_stats: impl FnOnce(
            &mut Self,
            &mut Context<Self>,
            Vec<(PathBuf, Option<SystemTime>)>,
            Duration,
        ) + 'static,
    ) {
        if paths.is_empty() {
            return;
        }
        let batch = self.thumb_batch(surface);
        if batch.task.is_some() {
            return;
        }
        batch.generation = batch.generation.wrapping_add(1);
        let generation = batch.generation;
        #[cfg(debug_assertions)]
        {
            self.render_effects.thumb_batches += 1;
        }
        let started = Instant::now();
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::Low, async move {
                let mut stats = Vec::with_capacity(paths.len());
                for path in paths {
                    let modified = std::fs::metadata(&path)
                        .and_then(|meta| meta.modified())
                        .ok();
                    stats.push((path, modified));
                }
                stats
            });
        let spawned = cx.spawn(async move |this, cx| {
            let stats = task.await;
            let elapsed = started.elapsed();
            let _ = this.update(cx, |this, cx| {
                let batch = this.thumb_batch(surface);
                if batch.generation != generation {
                    return;
                }
                batch.task = None;
                on_stats(this, cx, stats, elapsed);
                cx.notify();
            });
        });
        self.thumb_batch(surface).task = Some(spawned);
    }

    /// Start the decode for one tile whose mtime is already known.
    ///
    /// The cache deduplicates the request (in flight, unchanged, or already
    /// failed at this mtime) and the completion checks the owner/token pair, so
    /// a late batch result cannot overwrite a newer tile.
    pub(super) fn pump_thumbnail_at(
        &mut self,
        thumbs: &ThumbnailCache,
        key: ThumbKey,
        request: ThumbRequest,
        modified: Option<SystemTime>,
        cx: &mut Context<Self>,
    ) {
        let path = key.path.clone();
        let Some(modified) = modified else {
            // A missing file is a remembered miss for both policies: the live
            // sidebar drops the stale tile, the history strip keeps the last
            // decoded pixels. Either way the next frame must trust the miss
            // instead of re-statting the path (and notifying itself in a loop);
            // only a later revalidation or a recents change retries it.
            if matches!(request.missing, MissingTile::Drop)
                && let Some(previous) = thumbs.remove(&key)
            {
                release_images(vec![previous], cx);
            }
            thumbs.mark_failed(request.owner, key, None);
            return;
        };
        let Some(token) = thumbs.request(request.owner, &key, modified) else {
            return;
        };
        let cache = thumbs.clone();
        let background_path = path.clone();
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::Low, async move {
                // Network folders: a fresh disk tile skips the share round trip
                // entirely. Local folders always return `None` here and decode
                // from the file, which is cheaper than reading a cache file.
                if let Some(image) = crate::thumbnail_disk::load(
                    &background_path,
                    modified,
                    request.device,
                    request.mode,
                ) {
                    return Some(image);
                }
                let image = decode_cover(
                    background_path.clone(),
                    request.mode,
                    request.thumb_pixels,
                    request.device,
                    request.device,
                )
                .await;
                if let Some(image) = &image {
                    crate::thumbnail_disk::store(
                        &background_path,
                        modified,
                        request.device,
                        request.mode,
                        image,
                    );
                }
                image
            });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            cx.update(|cx| {
                let released = match result {
                    Some(image) => cache.complete(request.owner, token, key, modified, image),
                    None => {
                        cache.fail(request.owner, token, key, Some(modified));
                        None
                    }
                };
                if let Some(released) = released {
                    for image in released {
                        cx.drop_image(image, None);
                    }
                }
            });
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// Refresh the guide page's network tiles through the path-keyed disk
    /// cache instead of the `stat` batch.
    ///
    /// A fresh five-day entry is served without touching the share at all;
    /// only a missing or expired entry stats the file and decodes it (then
    /// writes both disk entries). Requests are claimed before the batch starts
    /// so the next frame sees them as trusted and does not queue them again.
    pub(super) fn spawn_guide_network_thumbs(
        &mut self,
        keys: Vec<ThumbKey>,
        request: ThumbRequest,
        cx: &mut Context<Self>,
    ) {
        if keys.is_empty() {
            return;
        }
        let batch = &mut self.empty_state.network_batch;
        if batch.task.is_some() {
            return;
        }
        let thumbs = self.empty_state.strip.thumbs.clone();
        let mut jobs = Vec::new();
        for key in keys {
            if let Some(token) = thumbs.request(request.owner, &key, NETWORK_TILE_MTIME) {
                jobs.push((key, token));
            }
        }
        if jobs.is_empty() {
            return;
        }
        batch.generation = batch.generation.wrapping_add(1);
        let generation = batch.generation;
        #[cfg(debug_assertions)]
        {
            self.render_effects.thumb_batches += 1;
        }
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::Low, async move {
                let mut results = Vec::with_capacity(jobs.len());
                for (key, token) in jobs {
                    let image = resolve_network_tile(&key.path, request).await;
                    results.push((key, token, image));
                }
                results
            });
        let spawned = cx.spawn(async move |this, cx| {
            let results = task.await;
            let _ = this.update(cx, |this, cx| {
                let batch = &mut this.empty_state.network_batch;
                if batch.generation != generation {
                    return;
                }
                batch.task = None;
                let current_mode = this.empty_state.strip.mode == Some(request.mode);
                for (key, token, image) in results {
                    if !current_mode {
                        thumbs.fail(request.owner, token, key, None);
                        continue;
                    }
                    let released = match image {
                        Some(image) => {
                            thumbs.complete(request.owner, token, key, NETWORK_TILE_MTIME, image)
                        }
                        None => {
                            thumbs.fail(request.owner, token, key, None);
                            None
                        }
                    };
                    if let Some(released) = released {
                        for image in released {
                            cx.drop_image(image, None);
                        }
                    }
                }
                cx.notify();
            });
        });
        self.empty_state.network_batch.task = Some(spawned);
    }
}

/// Resolve one recent-strip tile on a network folder.
///
/// Order: path-keyed five-day entry (no share traffic), the usual mtime-keyed
/// entry, then one stat plus decode. Every hit or decode (re)writes the
/// path-keyed entry, so the next visit stays local for five days.
async fn resolve_network_tile(path: &Path, request: ThumbRequest) -> Option<Arc<RenderImage>> {
    if let Some(image) = crate::thumbnail_disk::load_recent(path, request.device, request.mode) {
        return Some(image);
    }
    let modified = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()?;
    if let Some(image) = crate::thumbnail_disk::load(path, modified, request.device, request.mode) {
        crate::thumbnail_disk::store_recent(path, request.device, request.mode, &image);
        return Some(image);
    }
    let image = decode_cover(
        path.to_path_buf(),
        request.mode,
        request.thumb_pixels,
        request.device,
        request.device,
    )
    .await?;
    crate::thumbnail_disk::store(path, modified, request.device, request.mode, &image);
    crate::thumbnail_disk::store_recent(path, request.device, request.mode, &image);
    Some(image)
}
