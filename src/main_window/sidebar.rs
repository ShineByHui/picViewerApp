//! Picview-style thumbnail sidebar along the left edge of the viewer: one
//! cover-cropped tile per folder entry, the current image outlined in gold,
//! click to jump, scroll wheel to browse, auto-scroll to keep the current
//! image in view. The strip overlays the canvas without shifting the image,
//! exactly like Picview. Toggled from the quick bar, the View menu and
//! Settings (`sidebarenabled`).

use super::{
    InteractiveElement, IntoElement, MainWindow, MissingTile, ParentElement, RenderSettings,
    StatefulInteractiveElement, Styled, StyledImage, ThumbBatch, ThumbRequest, ThumbSurface,
    color_mode, perceived_brightness, release_images, revalidation_due,
};
use crate::app_state::AppState;
use crate::image_document::ColorSpaceMode;
use crate::thumbnail_cache::{ThumbKey, ThumbOwner, ThumbnailCache};
use gpui_kit::{
    AnyElement, AppContext, Context, MouseButton, MouseDownEvent, ObjectFit, ScrollEvent,
    SharedString, Window, div, img, px, rgb,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub(super) const SIDEBAR_WIDTH: f32 = 64.;
/// Square thumbnails, like Picview's filmstrip tiles.
const TILE_SIZE: f32 = 40.;
const TILE_GAP: f32 = 6.;
/// Slight rounding on the unselected image itself; the guide page's recent
/// strip uses the same radius.
pub(super) const TILE_RADIUS: f32 = 6.;
const CURRENT_BORDER: f32 = 2.;
const FRAME_SIZE: f32 = TILE_SIZE + CURRENT_BORDER * 2.;
const ITEM_HEIGHT: f32 = FRAME_SIZE + TILE_GAP;
/// Picview's gold outline around the current image.
const CURRENT_COLOR: u32 = 0xE8BC55;
/// Tiles decoded ahead of the visible range while scrolling.
const LOOKAHEAD: usize = 8;
/// Decoded tiles kept beyond the visible range before eviction.
const KEEP_MARGIN: usize = 60;
/// Concurrent thumbnail decodes; full-resolution decodes of large photos are
/// memory-hungry, so the strip feeds itself a few at a time.
const MAX_INFLIGHT: usize = 4;
/// A background revalidation batch slower than this marks the folder as slow:
/// periodic checks pause until the folder changes, a reload happens, or the
/// window regains focus. This covers volumes the platform misreports as local
/// (NFS/CIFS on Linux, junctions or cloud placeholders elsewhere).
const SLOW_REVALIDATION: Duration = Duration::from_secs(2);

/// Per-window thumbnail cache and scroll state for the sidebar.
#[derive(Default)]
pub(super) struct SidebarController {
    /// Shared with the render closure and other windows; clones share it.
    thumbs: ThumbnailCache,
    /// Surface this strip's tiles are charged to when swept.
    owner: ThumbOwner,
    /// Snapshot of the folder order the tiles are rendered in.
    entries: Rc<Vec<PathBuf>>,
    index_of: HashMap<PathBuf, usize>,
    /// Thumbnail keys and display names for `entries`, rebuilt only when the
    /// folder, color mode or tile size changes. Render and the per-frame pump
    /// loop index these; building a `ThumbKey` per visible tile per frame was
    /// a `PathBuf` clone plus a hash on every repaint.
    keys: Rc<Vec<ThumbKey>>,
    names: Rc<Vec<SharedString>>,
    key_mode: Option<ColorSpaceMode>,
    key_device: u32,
    dir: Option<PathBuf>,
    generation: u64,
    enabled: bool,
    scroll: gpui_kit::UniformListScrollHandle,
    last_index: Option<usize>,
    last_range: Option<(usize, usize)>,
    /// Last time cached mtimes were checked against the filesystem.
    last_validation: Option<Instant>,
    /// Whether the window was active on the previous sync, so regaining focus
    /// revalidates once instead of waiting for the timer.
    was_active: bool,
    /// Folder lives on a network volume: skip periodic revalidation, where a
    /// burst of stats would stall the UI thread for hundreds of milliseconds.
    network: bool,
    /// Color mode the cached tiles were decoded with; a change drops them.
    mode: Option<ColorSpaceMode>,
    /// Background mtime checks for the visible tiles. The UI thread must never
    /// `stat` the strip: a slow (or misdetected) network share used to stall
    /// both the 2 s tick and every scroll into a new range.
    pub(super) batch: ThumbBatch,
    /// The last batch exceeded [`SLOW_REVALIDATION`]; skip periodic checks
    /// until the folder changes, a reload happens, or focus returns.
    slow_volume: bool,
}

impl SidebarController {
    /// Late-arriving load flag for a single-file view (no folder to ask).
    pub(super) fn set_network(&mut self, network: bool) {
        self.network = network;
    }

    /// Test-only: make the periodic mtime revalidation look freshly done so a
    /// steady-repaint test cannot cross the 2 s tick on a slow runner.
    #[cfg(debug_assertions)]
    pub(super) fn mark_validated_for_test(&mut self) {
        self.last_validation = Some(Instant::now());
    }

    /// Whether the strip is actually drawn for these settings. Used by the
    /// overlay layout so the quick bar only reserves space for a visible strip.
    pub(super) fn visible(&self, enabled: bool) -> bool {
        enabled && !self.entries.is_empty()
    }

    pub(super) fn new(thumbs: ThumbnailCache, owner: ThumbOwner) -> Self {
        Self {
            thumbs,
            owner,
            ..Self::default()
        }
    }

    /// Drop the precomputed keys. Call this whenever `entries` is replaced,
    /// including a same-length list, so the next [`Self::ensure_keys`] rebuilds.
    fn invalidate_keys(&mut self) {
        self.key_mode = None;
    }

    /// Rebuild the per-entry thumbnail keys and display names after the
    /// folder, the working color mode or the device tile size changed. This is
    /// the only place that allocates them.
    fn ensure_keys(&mut self, mode: ColorSpaceMode, device: u32) {
        if self.key_mode == Some(mode) && self.key_device == device {
            return;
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
    }

    fn clear(&mut self, cx: &mut Context<MainWindow>) {
        let images = self.thumbs.clear_owner(self.owner);
        if !images.is_empty() {
            release_images(images, cx);
        }
        self.entries = Rc::new(Vec::new());
        self.index_of.clear();
        self.keys = Rc::new(Vec::new());
        self.names = Rc::new(Vec::new());
        self.key_mode = None;
        self.key_device = 0;
        self.dir = None;
        self.enabled = false;
        self.last_index = None;
        self.last_range = None;
        self.last_validation = None;
        self.mode = None;
        self.was_active = false;
        self.network = false;
        self.batch.reset();
        self.slow_volume = false;
    }
}

/// The plain scroll handle inside a uniform list handle, for offset/bounds.
fn base_scroll(handle: &gpui_kit::UniformListScrollHandle) -> gpui_kit::ScrollHandle {
    handle.0.borrow().base_handle.clone()
}

/// Mix two opaque colors per channel; `t` is the weight of `b`.
pub(super) fn mix(a: u32, b: u32, t: f32) -> u32 {
    let channel = |shift: u32| {
        let ca = ((a >> shift) & 0xFF) as f32;
        let cb = ((b >> shift) & 0xFF) as f32;
        (ca + (cb - ca) * t).round().clamp(0.0, 255.0) as u32
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

impl MainWindow {
    /// Keep the thumbnail cache fed for the visible scroll range and follow
    /// the folder cursor. Cheap per-frame key checks; decodes stay background.
    pub(super) fn sync_sidebar(
        &mut self,
        settings: &RenderSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self.session.folder.as_ref();
        // Borrow the identity fields for the change check: this runs every
        // frame, and cloning a PathBuf just to compare it is waste. The same
        // rule is documented in `view_sync::sync_view_state`.
        let single = self.session.file_path();
        let (dir, generation, len, first) = match folder {
            Some(folder) if !folder.is_empty() => (
                Some(folder.dir.as_path()),
                self.session.folder_scan.generation,
                folder.len(),
                folder.entries().first().map(PathBuf::as_path),
            ),
            _ => match single {
                Some(path) => (path.parent(), 0, 1, Some(path)),
                None => (None, 0, 0, None),
            },
        };
        if len == 0 {
            self.sidebar.clear(cx);
            return;
        }
        if !settings.sidebar_enabled && !self.compare.active {
            // Hidden: keep the cache warm so re-showing is instant; only the
            // empty state above and folder changes free it. Compare mode
            // always shows the strip so it can fill either pane.
            self.sidebar.enabled = false;
            return;
        }
        if !self.sidebar.enabled {
            self.sidebar.enabled = true;
            // Re-show: land back on the current image and re-check mtimes once.
            self.sidebar.last_index = None;
            self.sidebar.last_validation = None;
        }

        let identity_changed = self.sidebar.dir.as_deref() != dir
            || self.sidebar.generation != generation
            || self.sidebar.entries.len() != len
            || self.sidebar.entries.first().map(PathBuf::as_path) != first;
        if identity_changed {
            if self.sidebar.dir.as_deref() != dir {
                // Another folder: this window's old tiles are useless.
                let images = self.sidebar.thumbs.clear_owner(self.sidebar.owner);
                if !images.is_empty() {
                    release_images(images, cx);
                }
            }
            let entries: Vec<PathBuf> = match folder {
                Some(folder) => folder.entries().to_vec(),
                None => single.into_iter().map(Path::to_path_buf).collect(),
            };
            self.sidebar.index_of = entries
                .iter()
                .enumerate()
                .map(|(index, path)| (path.clone(), index))
                .collect();
            self.sidebar.entries = Rc::new(entries);
            // The entry list changed, possibly to a same-length one: force a
            // key rebuild instead of trusting the cached mode/device.
            self.sidebar.invalidate_keys();
            self.sidebar.thumbs.clear_failures_owner(self.sidebar.owner);
            self.sidebar.dir = dir.map(Path::to_path_buf);
            // Reuse the folder scan's answer; a single-file view without a
            // folder falls back to the current load's sampled flag, so the
            // render path never calls `is_network_path`.
            self.sidebar.network = match folder {
                Some(folder) if !folder.is_empty() => folder.is_network(),
                _ => self.session.load_on_network,
            };
            self.sidebar.generation = generation;
            self.sidebar.last_index = None;
            self.sidebar.last_range = None;
            // A new folder or a reload is a fresh chance for a slow volume.
            self.sidebar.slow_volume = false;
        }

        let mode = color_mode(cx);
        // Tiles decoded for another color mode are not interchangeable; drop
        // this surface's claims instead of letting them linger until the LRU.
        if self.sidebar.mode != Some(mode) {
            let images = self.sidebar.thumbs.clear_owner(self.sidebar.owner);
            release_images(images, cx);
            self.sidebar.mode = Some(mode);
            self.sidebar.last_validation = None;
            self.sidebar.last_range = None;
        }
        let ratio = window.scale_factor();
        let device = (TILE_SIZE * ratio).round().max(1.0) as u32;
        self.sidebar.ensure_keys(mode, device);
        // Decode straight to the tile, not to a full-screen proxy: a folder of
        // camera originals would otherwise decode hundreds of megapixels just
        // to fill a strip of 40 px squares.
        let thumb_pixels = crate::image_document::thumbnail_budget(device);

        let current = folder
            .map(|folder| self.sidebar_focus_index(folder))
            .unwrap_or(0);
        let base = base_scroll(&self.sidebar.scroll);
        let viewport_height = base.bounds().size.height.as_f32();
        let offset = (-base.offset().y.as_f32()).max(0.0);
        let (top, bottom) = visible_range(offset, viewport_height, len, current);

        if self.sidebar.last_range != Some((top, bottom)) {
            self.sidebar.last_range = Some((top, bottom));
            let keep_from = top.saturating_sub(KEEP_MARGIN);
            let keep_to = (bottom + KEEP_MARGIN).min(len);
            let index_of = &self.sidebar.index_of;
            let images = self.sidebar.thumbs.retain_owner(self.sidebar.owner, |key| {
                index_of.get(&key.path).is_none_or(|index| {
                    *index == current || (*index >= keep_from && *index < keep_to)
                })
            });
            self.sidebar
                .thumbs
                .retain_failures_owner(self.sidebar.owner, |key| {
                    index_of.get(&key.path).is_some_and(|index| {
                        *index == current || (*index >= keep_from && *index < keep_to)
                    })
                });
            if !images.is_empty() {
                release_images(images, cx);
            }
        }

        if self.sidebar.last_index != Some(current) {
            let strategy = if self.sidebar.last_index.is_none() {
                gpui_kit::ScrollStrategy::Center
            } else {
                gpui_kit::ScrollStrategy::Nearest
            };
            self.sidebar.scroll.scroll_to_item(current, strategy);
            self.sidebar.last_index = Some(current);
        }

        // A cache hit needs no filesystem check: revalidate only when the
        // window regains focus or the timer ticks, so a steady viewer (or an
        // animation at 60 fps) does no `stat` at all. Network shares skip
        // periodic revalidation entirely: a burst of stats there is slow enough
        // to freeze the window, and Reload re-reads the folder on demand.
        let active = window.is_window_active();
        let focus_gained = active && !self.sidebar.was_active;
        self.sidebar.was_active = active;
        if focus_gained {
            // Give a previously slow volume one more probe on focus.
            self.sidebar.slow_volume = false;
        }
        let now = Instant::now();
        let revalidate = !self.sidebar.network
            && !self.sidebar.slow_volume
            && revalidation_due(focus_gained, self.sidebar.last_validation, now);
        if revalidate {
            self.sidebar.last_validation = Some(now);
        }
        // No `stat` runs on the UI thread: uncached tiles are validated by one
        // background batch, and only the mtimes that come back start decodes.
        // A revalidation batch covers the whole visible range (unchanged mtimes
        // start no work); the new-tile batch stops at `MAX_INFLIGHT` so a slow
        // volume cannot make the strip wait behind a long queue of lookups.
        let thumbs = self.sidebar.thumbs.clone();
        let keys = self.sidebar.keys.clone();
        let owner = self.sidebar.owner;
        let mut paths = Vec::new();
        if revalidate {
            paths.extend(self.sidebar.entries[top..bottom].iter().cloned());
        } else if thumbs.pending_len(owner) < MAX_INFLIGHT {
            for index in top..bottom {
                if paths.len() >= MAX_INFLIGHT {
                    break;
                }
                if !thumbs.trust_without_stat(owner, &keys[index]) {
                    paths.push(keys[index].path.clone());
                }
            }
        }
        let request = ThumbRequest::new(owner, mode, thumb_pixels, device, MissingTile::Drop);
        self.spawn_thumb_stats(
            ThumbSurface::Sidebar,
            paths,
            cx,
            move |this, cx, stats, elapsed| {
                // The working color space changed while the batch ran: these
                // tiles were decodable for the old one.
                if this.sidebar.mode != Some(request.mode) {
                    return;
                }
                if elapsed >= SLOW_REVALIDATION {
                    // The volume is slower than a local disk (or the platform
                    // misreported it): stop periodic checks and let Reload or a
                    // focus regain probe it again.
                    this.sidebar.slow_volume = true;
                    crate::log_debug!(
                        "sidebar mtime checks took {elapsed:?}; pausing periodic checks"
                    );
                }
                for (path, modified) in stats {
                    // The folder or the visible range may have changed while
                    // the stats were running; only refresh tiles still shown.
                    let Some(index) = this.sidebar.index_of.get(&path).copied() else {
                        continue;
                    };
                    if this
                        .sidebar
                        .last_range
                        .is_none_or(|(top, bottom)| index < top || index >= bottom)
                    {
                        continue;
                    }
                    if this.sidebar.thumbs.pending_len(request.owner) >= MAX_INFLIGHT {
                        break;
                    }
                    let key = ThumbKey::new(path, request.mode, request.device, request.device);
                    this.pump_thumbnail_at(&thumbs, key, request, modified, cx);
                }
            },
        );
    }

    /// Thumbnail decode attempts so far. Used by UI tests to assert that a
    /// corrupt file is not retried on every frame.
    #[doc(hidden)]
    #[cfg(debug_assertions)]
    pub fn sidebar_thumbnail_attempts(&self) -> u64 {
        self.sidebar.thumbs.attempts(self.sidebar.owner)
    }

    /// Files whose thumbnail decode is currently marked as failed. Used by UI
    /// tests together with [`Self::sidebar_thumbnail_attempts`].
    #[doc(hidden)]
    pub fn sidebar_thumbnail_failures(&self) -> usize {
        self.sidebar.thumbs.failed_count(self.sidebar.owner)
    }

    /// Cached sidebar tiles for this window. Used by multi-window tests.
    #[doc(hidden)]
    pub fn sidebar_thumbnail_cache_len(&self) -> usize {
        self.sidebar.thumbs.owner_len(self.sidebar.owner)
    }

    /// The left thumbnail strip, or None while disabled / without a folder.
    pub(super) fn render_sidebar(
        &self,
        settings: &RenderSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if (!settings.sidebar_enabled && !self.compare.active) || self.sidebar.entries.is_empty() {
            return None;
        }
        let bright = perceived_brightness(settings.background) > 0.5;
        // A shade away from the canvas, like Picview's column over its background.
        let sidebar_bg = if bright {
            mix(settings.background, 0x000000, 0.08)
        } else {
            mix(settings.background, 0xFFFFFF, 0.04)
        };
        let placeholder = if bright { 0x00000014 } else { 0xFFFFFF1F };
        let hover_border = if bright { 0x00000055 } else { 0xFFFFFF55 };
        let scrollbar_color = if bright { 0x00000040 } else { 0xFFFFFF33 };

        let keys = self.sidebar.keys.clone();
        let names = self.sidebar.names.clone();
        let thumbs = self.sidebar.thumbs.clone();
        let owner = self.sidebar.owner;
        let current = self
            .session
            .folder
            .as_ref()
            .map(|folder| self.sidebar_focus_index(folder))
            .unwrap_or(0);
        let handle = self.sidebar.scroll.clone();
        let weak = cx.entity().downgrade();
        let count = keys.len();

        let list = gpui_kit::uniform_list("sidebar-thumbs", count, move |range, _window, _cx| {
            range
                .map(|index| {
                    let is_current = index == current;
                    let weak = weak.clone();
                    // Square tile; the selection is a concentric gold ring
                    // behind the rounded image, so frame and photo stay aligned.
                    let mut tile = div()
                        .id(("sidebar-thumb", index as u64))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(FRAME_SIZE))
                        .rounded(px(TILE_RADIUS + CURRENT_BORDER))
                        .bg(if is_current {
                            rgb(CURRENT_COLOR)
                        } else {
                            gpui_kit::rgba(0x00000000)
                        })
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_: &MouseDownEvent, _window, cx| {
                                cx.stop_propagation();
                                if let Some(entity) = weak.upgrade() {
                                    entity.update(cx, |this, cx| {
                                        this.open_sidebar_index(index, cx);
                                    });
                                }
                            },
                        );
                    if !is_current {
                        tile = tile.hover(move |style| style.bg(gpui_kit::rgba(hover_border)));
                    }
                    let thumb = thumbs.get(owner, &keys[index]);
                    if let Some(image) = thumb {
                        // Cover crops inside the img's own bounds and the
                        // corner radii apply to the visible sprite, so the
                        // rounding survives the crop.
                        tile = tile.child(
                            img(image)
                                .size(px(TILE_SIZE))
                                .object_fit(ObjectFit::Cover)
                                .rounded(px(TILE_RADIUS)),
                        );
                    } else {
                        tile = tile.child(
                            div()
                                .size(px(TILE_SIZE))
                                .rounded(px(TILE_RADIUS))
                                .bg(gpui_kit::rgba(placeholder)),
                        );
                    }
                    // The tooltip is built only on hover; defer the string
                    // clone until then instead of formatting a name per frame.
                    let names = names.clone();
                    tile = tile.tooltip(move |_, cx| {
                        cx.new(|_| crate::ui::title_bar::ControlTooltip {
                            text: names[index].clone(),
                        })
                        .into()
                    });
                    div()
                        .w_full()
                        .h(px(ITEM_HEIGHT))
                        .pt(px(TILE_GAP))
                        .flex()
                        .justify_center()
                        .child(tile)
                        .into_any_element()
                })
                .collect::<Vec<AnyElement>>()
        })
        .track_scroll(&handle)
        // Breathing room after the last tile when scrolled to the end;
        // uniform_list folds padding into its scroll bounds.
        .pb(px(10.))
        .size_full();

        // In glass mode the canvas runs full-bleed under the floating title
        // bar; keep the strip below it, like Picview's column below its bar.
        let top_inset = if crate::ui::title_bar::glass_enabled(window, settings.hide_titlebar) {
            crate::ui::title_bar::main_inset(window, settings.hide_titlebar)
        } else {
            0.
        };
        let mut strip = div()
            .absolute()
            .top(px(top_inset))
            .bottom(px(0.))
            .left(px(0.))
            .w(px(SIDEBAR_WIDTH))
            .bg(rgb(crate::theme::display_color(window, sidebar_bg)))
            // Clicks and wheel on the strip must not pan, zoom or flip the
            // image underneath it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                }),
            )
            .on_scroll(cx.listener(|_, _: &ScrollEvent, _, cx| {
                cx.stop_propagation();
            }))
            .child(list);

        // GPUI draws no scrollbar for scrollable divs; paint a thin thumb in
        // the strip's own palette instead of the platform default.
        let base = base_scroll(&handle);
        let viewport_height = base.bounds().size.height.as_f32();
        let max_offset = base.max_offset().y.as_f32();
        if viewport_height > 0.0 && max_offset > 0.5 {
            let content_height = viewport_height + max_offset;
            let thumb_height = (viewport_height * viewport_height / content_height).max(24.0);
            let progress = ((-base.offset().y.as_f32()) / max_offset).clamp(0.0, 1.0);
            strip = strip.child(
                div()
                    .absolute()
                    .right(px(2.))
                    .top(px(progress * (viewport_height - thumb_height)))
                    .w(px(3.))
                    .h(px(thumb_height))
                    .rounded(px(1.5))
                    .bg(gpui_kit::rgba(scrollbar_color)),
            );
        }
        Some(strip.into_any_element())
    }

    /// Jump to the folder entry behind a sidebar tile.
    fn open_sidebar_index(&mut self, index: usize, cx: &mut Context<Self>) {
        // While comparing, a strip click fills the targeted pane instead of
        // leaving compare mode.
        if self.compare.active {
            self.assign_compare_sidebar(index, cx);
            return;
        }
        let Some(path) = self.sidebar.entries.get(index).cloned() else {
            return;
        };
        if let Some(folder) = self.session.folder.as_mut() {
            folder.select(&path);
        }
        self.stop_slideshow(cx);
        self.open_path(path, false, cx);
    }

    /// Flip the persisted sidebar preference and repaint every main window.
    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        {
            let state = cx.global_mut::<AppState>();
            let enabled = !state.settings().sidebar_enabled;
            state.settings_mut().sidebar_enabled = enabled;
            state.save();
        }
        cx.notify();
        // refresh_menus reads every main window entity (prune_main_windows);
        // inside this window's action callback that would double-lease self.
        // Defer past the update, like release_images does.
        cx.defer(|cx| {
            crate::windows::refresh_menus(cx);
            let windows = cx.global::<AppState>().windows.main_windows.clone();
            for view in windows {
                view.update(cx, |_, cx| cx.notify());
            }
        });
    }
}

/// Visible tile range with lookahead, always a valid slice of `0..len`.
///
/// The scroll offset survives a folder switch until the next layout pass, so a
/// long, scrolled folder followed by a short one can otherwise produce
/// `top > bottom` and panic when slicing the entries.
fn visible_range(offset: f32, viewport_height: f32, len: usize, current: usize) -> (usize, usize) {
    let (top, bottom) = if viewport_height > 0.0 {
        (
            (offset / ITEM_HEIGHT).floor() as usize,
            ((offset + viewport_height) / ITEM_HEIGHT).ceil() as usize,
        )
    } else {
        // First frame: no layout yet, feed the neighbourhood of the current
        // image so the strip is populated when it appears.
        (current.saturating_sub(LOOKAHEAD), current + LOOKAHEAD + 1)
    };
    let top = top.saturating_sub(LOOKAHEAD);
    let bottom = (bottom + LOOKAHEAD).min(len);
    (top.min(bottom), bottom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::main_window::REVALIDATE_INTERVAL;

    #[test]
    fn stale_scroll_offset_is_clamped_to_the_new_folder() {
        // After switching from a long, scrolled folder to a short one the
        // persisted scroll offset is still large; the visible range must stay
        // a valid, non-inverted slice of the new entry list.
        let (top, bottom) = visible_range(10_000.0, 500.0, 3, 0);
        assert!(top <= bottom);
        assert!(bottom <= 3);
        let (top, bottom) = visible_range(0.0, 0.0, 0, 0);
        assert_eq!((top, bottom), (0, 0));
    }

    #[test]
    fn mix_blends_channels_and_clamps() {
        assert_eq!(mix(0x000000, 0xFFFFFF, 0.0), 0x000000);
        assert_eq!(mix(0x000000, 0xFFFFFF, 1.0), 0xFFFFFF);
        assert_eq!(mix(0x212121, 0xFFFFFF, 0.04), 0x2A2A2A);
    }

    #[test]
    fn cached_tiles_revalidate_on_focus_or_interval_only() {
        let now = Instant::now();
        assert!(revalidation_due(false, None, now));
        assert!(revalidation_due(true, Some(now), now));
        assert!(!revalidation_due(false, Some(now), now));
        assert!(!revalidation_due(
            false,
            Some(now),
            now + REVALIDATE_INTERVAL / 2
        ));
        assert!(revalidation_due(
            false,
            Some(now),
            now + REVALIDATE_INTERVAL
        ));
    }

    #[test]
    fn thumbnail_keys_follow_entries() {
        let mut sidebar = SidebarController::new(ThumbnailCache::default(), ThumbOwner::sidebar(1));
        sidebar.entries = Rc::new(vec![PathBuf::from("/a/1.png"), PathBuf::from("/a/2.png")]);
        sidebar.ensure_keys(ColorSpaceMode::AutoDetect, 80);
        assert_eq!(sidebar.keys.len(), 2);
        assert_eq!(sidebar.keys[1].path, PathBuf::from("/a/2.png"));
        assert_eq!(&*sidebar.names[0], "1.png");

        // A same-length replacement must rebuild after `invalidate_keys`;
        // otherwise the strip would ask the cache for the previous files.
        sidebar.entries = Rc::new(vec![PathBuf::from("/a/3.png"), PathBuf::from("/a/4.png")]);
        sidebar.invalidate_keys();
        sidebar.ensure_keys(ColorSpaceMode::AutoDetect, 80);
        assert_eq!(sidebar.keys[0].path, PathBuf::from("/a/3.png"));
        assert_eq!(&*sidebar.names[1], "4.png");

        // A new device tile size rebuilds without an explicit invalidate.
        sidebar.ensure_keys(ColorSpaceMode::AutoDetect, 160);
        assert_eq!(sidebar.keys[0].width, 160);
        assert_eq!(sidebar.keys[0].height, 160);
    }
}
