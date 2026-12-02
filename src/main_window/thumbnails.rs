//! Thumbnail surface plumbing shared by the sidebar strip and the guide page.
//!
//! Both surfaces walk a list of paths, keep the shared [`ThumbnailCache`] fed,
//! and trust cached tiles between revalidation ticks. Only the selection policy
//! differs: the sidebar mirrors a live directory listing and drops tiles whose
//! file vanished, while the guide page shows history and keeps the last tile.

use super::{MainWindow, release_images};
use crate::image_document::ColorSpaceMode;
use crate::thumbnail_cache::{ThumbKey, ThumbOwner, ThumbnailCache, decode_cover};
use gpui_kit::{Context, Priority};
use std::time::{Duration, Instant};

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

impl MainWindow {
    /// Validate one tile and start its decode when one is needed.
    ///
    /// The protocol behind both thumbnail surfaces: trust cached/failed tiles
    /// between revalidation ticks, stat the file, claim the key with a request
    /// token, then hand the result back through the shared cache. A late
    /// completion is ignored by the owner/token check inside the cache.
    ///
    /// `key` is borrowed: the steady-state path is a cache hit and must not
    /// clone a `PathBuf` per tile per frame. Only an actual decode takes an
    /// owned copy.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pump_thumbnail(
        &mut self,
        thumbs: &ThumbnailCache,
        owner: ThumbOwner,
        key: &ThumbKey,
        mode: ColorSpaceMode,
        thumb_pixels: u64,
        device: u32,
        revalidate: bool,
        missing: MissingTile,
        cx: &mut Context<Self>,
    ) {
        if !revalidate && thumbs.trust_without_stat(owner, key) {
            return;
        }
        let key = key.clone();
        let path = key.path.clone();
        let modified = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok();
        self.pump_thumbnail_at(
            thumbs,
            owner,
            key,
            mode,
            thumb_pixels,
            device,
            modified,
            missing,
            cx,
        );
    }

    /// Same as [`Self::pump_thumbnail`] with the mtime already known. The
    /// sidebar's background revalidation uses this so a slow `stat` never runs
    /// on the UI thread.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pump_thumbnail_at(
        &mut self,
        thumbs: &ThumbnailCache,
        owner: ThumbOwner,
        key: ThumbKey,
        mode: ColorSpaceMode,
        thumb_pixels: u64,
        device: u32,
        modified: Option<std::time::SystemTime>,
        missing: MissingTile,
        cx: &mut Context<Self>,
    ) {
        let path = key.path.clone();
        let Some(modified) = modified else {
            if matches!(missing, MissingTile::Drop) {
                if let Some(previous) = thumbs.remove(&key) {
                    release_images(vec![previous], cx);
                }
                thumbs.mark_failed(owner, key, None);
            }
            return;
        };
        let Some(request) = thumbs.request(owner, &key, modified) else {
            return;
        };
        let cache = thumbs.clone();
        let background_path = path.clone();
        let task = cx.background_executor().spawn_with_priority(
            Priority::Low,
            decode_cover(background_path, mode, thumb_pixels, device, device),
        );
        cx.spawn(async move |this, cx| {
            let result = task.await;
            cx.update(|cx| {
                let released = match result {
                    Some(image) => cache.complete(owner, request, key, modified, image),
                    None => {
                        cache.fail(owner, request, key, Some(modified));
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
}
