//! Shared state and sync pipeline for thumbnail strips.
//!
//! The sidebar, the gallery grid and the guide page's recent strip all mirror
//! a list of paths into the shared [`ThumbnailCache`] under their own owner:
//! they compare the source identity, rebuild keys on color-mode or tile-size
//! changes, keep only the tiles around the visible range, skip periodic
//! revalidation on slow volumes, and feed uncached paths through one
//! background `stat` batch. This module holds that state once; each surface
//! keeps only what is truly its own (selection, columns, scroll target).
//!
//! No surface may `stat` on the UI thread: a burst of lookups on a slow (or
//! misdetected) network share is what used to freeze scrolling into a new
//! range and every revalidation tick. New or stale tiles are validated by one
//! background batch ([`MainWindow::spawn_thumb_stats`]) and only then handed to
//! [`MainWindow::pump_thumbnail_at`], which starts the decode.

use super::thumbnails::{ThumbBatch, ThumbRequest, ThumbSurface, revalidation_due};
use super::{MainWindow, release_images};
use crate::image_document::ColorSpaceMode;
use crate::thumbnail_cache::{ThumbKey, ThumbOwner, ThumbnailCache};
use gpui_kit::{Context, ScrollStrategy, SharedString, UniformListScrollHandle, Window};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

/// Concurrent thumbnail decodes per strip; full-resolution decodes of large
/// photos are memory-hungry, so a strip feeds itself a few at a time.
pub(super) const STRIP_MAX_INFLIGHT: usize = 4;

/// A background revalidation batch slower than this marks the folder as slow:
/// periodic checks pause until the folder changes, a reload happens, or the
/// window regains focus. This covers volumes the platform misreports as local
/// (NFS/CIFS on Linux, junctions or cloud placeholders elsewhere).
pub(super) const SLOW_REVALIDATION: Duration = Duration::from_secs(2);

/// The plain scroll handle inside a uniform list handle, for offset/bounds.
pub(super) fn base_scroll(handle: &UniformListScrollHandle) -> gpui_kit::ScrollHandle {
    handle.0.borrow().base_handle.clone()
}

/// Per-surface strip state: entry snapshot, precomputed keys, cache claims and
/// the bookkeeping that decides when cached mtimes are revalidated.
#[derive(Default)]
pub(super) struct ThumbStrip {
    /// Shared with the render closure and other windows; clones share it.
    pub(super) thumbs: ThumbnailCache,
    /// Surface this strip's tiles are charged to when swept.
    pub(super) owner: ThumbOwner,
    /// Snapshot of the entry order the tiles are rendered in.
    pub(super) entries: Rc<Vec<PathBuf>>,
    /// Path to entry index for windowed retention (sidebar/gallery).
    pub(super) index_of: HashMap<PathBuf, usize>,
    /// Thumbnail keys and display names for `entries`, rebuilt only when the
    /// list, color mode or tile size changes. Render and the per-frame pump
    /// loop index these; building a `ThumbKey` per visible tile per frame was
    /// a `PathBuf` clone plus a hash on every repaint.
    pub(super) keys: Rc<Vec<ThumbKey>>,
    pub(super) names: Rc<Vec<SharedString>>,
    key_mode: Option<ColorSpaceMode>,
    key_device: u32,
    /// Directory the cached `entries` came from (sidebar/gallery identity).
    pub(super) dir: Option<PathBuf>,
    /// Folder scan revision the cached `entries` were built from.
    generation: u64,
    /// Color mode the cached tiles were decoded with; a change drops them.
    pub(super) mode: Option<ColorSpaceMode>,
    pub(super) scroll: UniformListScrollHandle,
    /// Entry index the list was last scrolled to.
    pub(super) last_scrolled: Option<usize>,
    /// Last visible entry range fed to the cache, as `(top, bottom)`.
    pub(super) last_range: Option<(usize, usize)>,
    /// Last time cached mtimes were checked against the filesystem.
    pub(super) last_validation: Option<Instant>,
    /// Whether the window was active on the previous sync, so regaining focus
    /// revalidates once instead of waiting for the timer.
    was_active: bool,
    /// Folder lives on a network volume: skip periodic revalidation, where a
    /// burst of stats would stall the UI thread for hundreds of milliseconds.
    pub(super) network: bool,
    /// Background mtime checks for the visible tiles. The UI thread must never
    /// `stat` the strip: a slow (or misdetected) network share used to stall
    /// both the 2 s tick and every scroll into a new range.
    pub(super) batch: ThumbBatch,
    /// The last batch exceeded [`SLOW_REVALIDATION`]; skip periodic checks
    /// until the folder changes, a reload happens, or focus returns.
    pub(super) slow_volume: bool,
}

impl ThumbStrip {
    pub(super) fn new(thumbs: ThumbnailCache, owner: ThumbOwner) -> Self {
        Self {
            thumbs,
            owner,
            ..Self::default()
        }
    }

    /// Drop this surface's cached tiles (and remember the failures cleared).
    pub(super) fn drop_tiles(&mut self, cx: &mut Context<MainWindow>) {
        let images = self.thumbs.clear_owner(self.owner);
        if !images.is_empty() {
            release_images(images, cx);
        }
    }

    /// Empty the strip completely: drop tiles, forget the entry snapshot, keys,
    /// range, validation and slow-volume state. Used by the sidebar when the
    /// source list disappears.
    pub(super) fn clear(&mut self, cx: &mut Context<MainWindow>) {
        self.drop_tiles(cx);
        self.entries = Rc::new(Vec::new());
        self.index_of.clear();
        self.keys = Rc::new(Vec::new());
        self.names = Rc::new(Vec::new());
        self.key_mode = None;
        self.key_device = 0;
        self.dir = None;
        self.mode = None;
        self.last_scrolled = None;
        self.last_range = None;
        self.last_validation = None;
        self.was_active = false;
        self.network = false;
        self.batch.reset();
        self.slow_volume = false;
    }

    /// Drop the precomputed keys. Call this whenever `entries` is replaced,
    /// including a same-length list, so the next [`Self::ensure_keys`] rebuilds.
    pub(super) fn invalidate_keys(&mut self) {
        self.key_mode = None;
    }

    /// Rebuild the per-entry thumbnail keys and display names after the entry
    /// list, the working color mode or the device tile size changed. Returns
    /// true when the keys were rebuilt.
    pub(super) fn ensure_keys(&mut self, mode: ColorSpaceMode, device: u32) -> bool {
        if self.key_mode == Some(mode) && self.key_device == device {
            return false;
        }
        self.keys = Rc::new(
            self.entries
                .iter()
                .map(|path| ThumbKey::new(path, mode, device, device))
                .collect(),
        );
        self.names = Rc::new(
            self.entries
                .iter()
                .map(|path| {
                    SharedString::from(
                        path.file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    )
                })
                .collect(),
        );
        self.key_mode = Some(mode);
        self.key_device = device;
        true
    }

    /// Whether the entry snapshot must be rebuilt: another directory, scan
    /// revision, length or first entry than the cached one.
    pub(super) fn source_changed(
        &self,
        dir: Option<&Path>,
        generation: u64,
        len: usize,
        first: Option<&Path>,
    ) -> bool {
        self.dir.as_deref() != dir
            || self.generation != generation
            || self.entries.len() != len
            || self.entries.first().map(PathBuf::as_path) != first
    }

    /// Replace the cached entry snapshot for a directory source. Drops this
    /// strip's tiles when the directory changed, clears failure memory and
    /// invalidates keys and the visible range. Callers reset their own cursor
    /// fields (selection, scroll target) afterwards.
    pub(super) fn install_entries(
        &mut self,
        entries: Vec<PathBuf>,
        dir: Option<&Path>,
        generation: u64,
        network: bool,
        cx: &mut Context<MainWindow>,
    ) {
        if self.dir.as_deref() != dir {
            // Another folder: this surface's old tiles are useless.
            self.drop_tiles(cx);
        }
        self.index_of = entries
            .iter()
            .enumerate()
            .map(|(index, path)| (path.clone(), index))
            .collect();
        self.entries = Rc::new(entries);
        self.invalidate_keys();
        self.thumbs.clear_failures_owner(self.owner);
        self.dir = dir.map(Path::to_path_buf);
        self.network = network;
        self.generation = generation;
        self.last_range = None;
        self.slow_volume = false;
    }

    /// Swap in a non-directory entry list (the guide page's recent files):
    /// rebuilds the lookup table and forces the next key rebuild, without the
    /// directory-change bookkeeping of [`Self::install_entries`].
    pub(super) fn replace_entries(&mut self, entries: Vec<PathBuf>) {
        self.index_of = entries
            .iter()
            .enumerate()
            .map(|(index, path)| (path.clone(), index))
            .collect();
        self.entries = Rc::new(entries);
        self.invalidate_keys();
    }

    /// Drop cached tiles when the working color space changed; tiles decoded
    /// for another mode are not interchangeable. Returns true when it changed.
    pub(super) fn ensure_mode(
        &mut self,
        mode: ColorSpaceMode,
        cx: &mut Context<MainWindow>,
    ) -> bool {
        if self.mode == Some(mode) {
            return false;
        }
        self.drop_tiles(cx);
        self.mode = Some(mode);
        self.last_validation = None;
        self.last_range = None;
        true
    }

    /// Update window activity, reset the slow-volume gate on focus gain, and
    /// decide whether cached mtimes should be checked against the filesystem
    /// now. `skip_network` surfaces skip periodic checks on network folders
    /// entirely (the guide page handles its network tiles through the disk
    /// cache instead).
    pub(super) fn begin_validation(&mut self, window: &Window, skip_network: bool) -> bool {
        let active = window.is_window_active();
        let focus_gained = active && !self.was_active;
        self.was_active = active;
        if focus_gained {
            // Give a previously slow volume one more probe on focus.
            self.slow_volume = false;
        }
        let now = Instant::now();
        let revalidate = !(skip_network && self.network)
            && !self.slow_volume
            && revalidation_due(focus_gained, self.last_validation, now);
        if revalidate {
            self.last_validation = Some(now);
        }
        revalidate
    }

    /// Keep tiles (and failure records) for the pinned entry indices and the
    /// `keep_from..keep_to` band, releasing everything else. Unknown paths are
    /// kept as tiles (defensive: a key without an index cannot be placed) and
    /// dropped as failure records.
    pub(super) fn retain_visible(
        &mut self,
        keep_from: usize,
        keep_to: usize,
        pinned: &[usize],
        cx: &mut Context<MainWindow>,
    ) {
        let index_of = &self.index_of;
        let keep =
            |index: usize| pinned.contains(&index) || (index >= keep_from && index < keep_to);
        let images = self.thumbs.retain_owner(self.owner, |key| {
            index_of.get(&key.path).is_none_or(|index| keep(*index))
        });
        self.thumbs.retain_failures_owner(self.owner, |key| {
            index_of.get(&key.path).is_some_and(|index| keep(*index))
        });
        if !images.is_empty() {
            release_images(images, cx);
        }
    }

    /// Paths the visible range needs validated: the whole range on a
    /// revalidation tick (unchanged mtimes start no work), otherwise at most
    /// [`STRIP_MAX_INFLIGHT`] uncached paths so a slow volume cannot make the
    /// strip wait behind a long queue of lookups.
    pub(super) fn paths_to_validate(
        &self,
        range: std::ops::Range<usize>,
        revalidate: bool,
    ) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if revalidate {
            paths.extend(self.entries[range].iter().cloned());
        } else if self.thumbs.pending_len(self.owner) < STRIP_MAX_INFLIGHT {
            for index in range {
                if paths.len() >= STRIP_MAX_INFLIGHT {
                    break;
                }
                if !self
                    .thumbs
                    .trust_without_stat(self.owner, &self.keys[index])
                {
                    paths.push(self.keys[index].path.clone());
                }
            }
        }
        paths
    }

    /// Scroll the list to `entry` (at row `row` for multi-column grids) when
    /// the tracked target moved. The first landing centers, later ones use the
    /// nearest edge.
    pub(super) fn scroll_to(&mut self, entry: usize, row: usize) {
        if self.last_scrolled != Some(entry) {
            let strategy = if self.last_scrolled.is_none() {
                ScrollStrategy::Center
            } else {
                ScrollStrategy::Nearest
            };
            self.scroll.scroll_to_item(row, strategy);
            self.last_scrolled = Some(entry);
        }
    }
}

/// A selector for one surface's strip inside `MainWindow`.
pub(super) type StripSlot = fn(&mut MainWindow) -> &mut ThumbStrip;

/// How a surface's background `stat` results turn into decodes.
pub(super) struct StripStats {
    pub(super) slot: StripSlot,
    /// Extra gate checked when the batch lands (the gallery is only fed while
    /// its overlay is open).
    pub(super) active: fn(&MainWindow) -> bool,
    pub(super) surface: ThumbSurface,
    /// Visible-range filter, decode cap and slow-volume gate. The guide strip
    /// lists at most ten tiles and has no scroll window.
    pub(super) windowed: bool,
}

/// `(path, mtime)` pairs returned by one background `stat` batch.
type StatResults = Vec<(PathBuf, Option<SystemTime>)>;

/// Build the `on_stats` callback for [`MainWindow::spawn_thumb_stats`]: pump the
/// tiles the strip still wants and remember slow volumes. Windowed strips only
/// refresh tiles still inside the current visible range and stop at the
/// inflight cap; the guide strip pumps every result.
pub(super) fn stats_callback(
    policy: StripStats,
    request: ThumbRequest,
) -> impl FnOnce(&mut MainWindow, &mut Context<MainWindow>, StatResults, Duration) + 'static {
    move |this, cx, stats, elapsed| {
        let is_active = (policy.active)(this);
        let strip = (policy.slot)(this);
        // The working color space changed while the batch ran: these tiles
        // were decodable for the old one.
        if !is_active || strip.mode != Some(request.mode) {
            return;
        }
        if policy.windowed && elapsed >= SLOW_REVALIDATION {
            // The volume is slower than a local disk (or the platform
            // misreported it): stop periodic checks and let Reload or a focus
            // regain probe it again.
            strip.slow_volume = true;
            crate::log_debug!(
                "{} mtime checks took {elapsed:?}; pausing periodic checks",
                policy.surface.label()
            );
        }
        let mut candidates: Vec<(ThumbKey, Option<SystemTime>)> = Vec::new();
        for (path, modified) in stats {
            if policy.windowed {
                // The folder or the visible range may have changed while the
                // stats were running; only refresh tiles still shown.
                let Some(index) = strip.index_of.get(&path).copied() else {
                    continue;
                };
                if strip
                    .last_range
                    .is_none_or(|(top, bottom)| index < top || index >= bottom)
                {
                    continue;
                }
            }
            candidates.push((
                ThumbKey::new(path, request.mode, request.device, request.device),
                modified,
            ));
        }
        let thumbs = strip.thumbs.clone();
        for (key, modified) in candidates {
            if policy.windowed && thumbs.pending_len(request.owner) >= STRIP_MAX_INFLIGHT {
                break;
            }
            this.pump_thumbnail_at(&thumbs, key, request, modified, cx);
        }
    }
}
