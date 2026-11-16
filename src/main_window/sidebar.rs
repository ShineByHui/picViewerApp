//! Picview-style thumbnail sidebar along the left edge of the viewer: one
//! cover-cropped tile per folder entry, the current image outlined in gold,
//! click to jump, scroll wheel to browse, auto-scroll to keep the current
//! image in view. The strip overlays the canvas without shifting the image,
//! exactly like Picview. Toggled from the quick bar, the View menu and
//! Settings (`sidebarenabled`).

use super::*;

const SIDEBAR_WIDTH: f32 = 64.;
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
/// How often cached tiles are re-checked against the filesystem. Between
/// ticks (and while the window is inactive) a cache hit needs no `stat`, so
/// the steady state does no disk I/O at all.
const REVALIDATE_INTERVAL: Duration = Duration::from_secs(2);

/// Cached cover-cropped tiles, keyed by path and validated by mtime.
type ThumbCache = Rc<RefCell<HashMap<PathBuf, (std::time::SystemTime, Arc<RenderImage>)>>>;

/// Per-window thumbnail cache and scroll state for the sidebar.
#[derive(Default)]
pub(super) struct SidebarController {
    /// Shared with the render closure: cloning the map every frame would copy
    /// one `PathBuf` per cached tile.
    thumbs: ThumbCache,
    pending: HashSet<PathBuf>,
    /// Files whose thumbnail decode failed (or that could not be read), keyed
    /// by the mtime at the failure. `None` means stat itself failed. Skipped
    /// until the mtime changes or the folder is re-read, so one corrupt file
    /// cannot trigger a decode attempt on every frame.
    failed: HashMap<PathBuf, Option<std::time::SystemTime>>,
    /// Thumbnail decode attempts so far, for the failure-retry regression
    /// test. Intentionally a lifetime counter: `clear()` does not reset it,
    /// tests compare before/after readings.
    thumb_attempts: u64,
    /// Snapshot of the folder order the tiles are rendered in.
    entries: Rc<Vec<PathBuf>>,
    index_of: HashMap<PathBuf, usize>,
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
}

impl SidebarController {
    fn clear(&mut self, cx: &mut Context<MainWindow>) {
        let images: Vec<Arc<RenderImage>> = self
            .thumbs
            .borrow_mut()
            .drain()
            .map(|(_, (_, image))| image)
            .collect();
        if !images.is_empty() {
            release_images(images, cx);
        }
        self.pending.clear();
        self.failed.clear();
        self.entries = Rc::new(Vec::new());
        self.index_of.clear();
        self.dir = None;
        self.enabled = false;
        self.last_index = None;
        self.last_range = None;
        self.last_validation = None;
        self.was_active = false;
        self.network = false;
    }
}

/// Whether cached tile mtimes should be checked against the filesystem again.
///
/// Cache hits are trusted between ticks: a steady viewer, a slideshow or an
/// animation playing at 60 fps otherwise issues one `stat` per visible tile per
/// frame, which on SMB/NFS can stall the whole window.
fn revalidation_due(focus_gained: bool, last: Option<Instant>, now: Instant) -> bool {
    focus_gained
        || last.is_none_or(|checked| now.saturating_duration_since(checked) >= REVALIDATE_INTERVAL)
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
    pub(super) fn sync_sidebar(&mut self, window: &Window, cx: &mut Context<Self>) {
        let settings = app_state::state(cx).settings().clone();
        let folder = self.session.folder.as_ref();
        let single = self.session.file_path_owned();
        let (dir, generation, len, first) = match folder {
            Some(folder) if !folder.is_empty() => (
                Some(folder.dir.clone()),
                self.session.folder_scan_generation,
                folder.len(),
                folder.entries().first().cloned(),
            ),
            _ => match &single {
                Some(path) => (
                    path.parent().map(Path::to_path_buf),
                    0,
                    1,
                    Some(path.clone()),
                ),
                None => (None, 0, 0, None),
            },
        };
        if len == 0 {
            self.sidebar.clear(cx);
            return;
        }
        if !settings.sidebar_enabled {
            // Hidden: keep the cache warm so re-showing is instant; only the
            // empty state above and folder changes free it.
            self.sidebar.enabled = false;
            return;
        }
        if !self.sidebar.enabled {
            self.sidebar.enabled = true;
            // Re-show: land back on the current image and re-check mtimes once.
            self.sidebar.last_index = None;
            self.sidebar.last_validation = None;
        }

        let identity_changed = self.sidebar.dir != dir
            || self.sidebar.generation != generation
            || self.sidebar.entries.len() != len
            || self.sidebar.entries.first() != first.as_ref();
        if identity_changed {
            if self.sidebar.dir != dir {
                // Another folder: the old tiles are useless, free them.
                let images: Vec<Arc<RenderImage>> = self
                    .sidebar
                    .thumbs
                    .borrow_mut()
                    .drain()
                    .map(|(_, (_, image))| image)
                    .collect();
                if !images.is_empty() {
                    release_images(images, cx);
                }
                self.sidebar.pending.clear();
            }
            let entries = match folder {
                Some(folder) => folder.entries().to_vec(),
                None => single.into_iter().collect(),
            };
            self.sidebar.index_of = entries
                .iter()
                .enumerate()
                .map(|(index, path)| (path.clone(), index))
                .collect();
            self.sidebar.failed.clear();
            self.sidebar.entries = Rc::new(entries);
            self.sidebar.dir = dir;
            self.sidebar.network = self
                .sidebar
                .dir
                .as_ref()
                .is_some_and(|dir| crate::platform::current().is_network_path(dir));
            self.sidebar.generation = generation;
            self.sidebar.last_index = None;
            self.sidebar.last_range = None;
        }

        let current = folder.map(Folder::index).unwrap_or(0);
        let base = base_scroll(&self.sidebar.scroll);
        let viewport_height = base.bounds().size.height.as_f32();
        let offset = (-base.offset().y.as_f32()).max(0.0);
        let (top, bottom) = if viewport_height > 0.0 {
            (
                (offset / ITEM_HEIGHT).floor() as usize,
                ((offset + viewport_height) / ITEM_HEIGHT).ceil() as usize,
            )
        } else {
            // First frame: no layout yet, feed the neighbourhood of the
            // current image so the strip is populated when it appears.
            (current.saturating_sub(LOOKAHEAD), current + LOOKAHEAD + 1)
        };
        let top = top.saturating_sub(LOOKAHEAD);
        let bottom = (bottom + LOOKAHEAD).min(len);

        if self.sidebar.last_range != Some((top, bottom)) {
            self.sidebar.last_range = Some((top, bottom));
            let keep_from = top.saturating_sub(KEEP_MARGIN);
            let keep_to = (bottom + KEEP_MARGIN).min(len);
            let index_of = &self.sidebar.index_of;
            let mut thumbs = self.sidebar.thumbs.borrow_mut();
            let stale: Vec<PathBuf> = thumbs
                .keys()
                .filter(|path| {
                    index_of.get(*path).is_some_and(|index| {
                        (*index < keep_from || *index >= keep_to) && *index != current
                    })
                })
                .cloned()
                .collect();
            let images: Vec<Arc<RenderImage>> = stale
                .iter()
                .filter_map(|path| thumbs.remove(path).map(|(_, image)| image))
                .collect();
            drop(thumbs);
            self.sidebar.failed.retain(|path, _| {
                index_of.get(path).is_some_and(|index| {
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

        let mode = color_mode(cx);
        let ratio = window.scale_factor();
        let device_width = (TILE_SIZE * ratio).round().max(1.0) as u32;
        let device_height = (TILE_SIZE * ratio).round().max(1.0) as u32;
        // Decode straight to the tile, not to a full-screen proxy: a folder of
        // camera originals would otherwise decode hundreds of megapixels just
        // to fill a strip of 40 px squares.
        let thumb_pixels = crate::image_document::thumbnail_budget(device_width.max(device_height));
        // A cache hit needs no filesystem check: revalidate only when the
        // window regains focus or the timer ticks, so a steady viewer (or an
        // animation playing at 60 fps) does no `stat` at all. New tiles are
        // always validated because they are not cached yet. Network shares skip
        // periodic revalidation entirely: a burst of stats there is slow enough
        // to freeze the window, and Reload re-reads the folder on demand.
        let active = window.is_window_active();
        let focus_gained = active && !self.sidebar.was_active;
        self.sidebar.was_active = active;
        let now = Instant::now();
        let revalidate = !self.sidebar.network
            && revalidation_due(focus_gained, self.sidebar.last_validation, now);
        if revalidate {
            self.sidebar.last_validation = Some(now);
        }
        for index in top..bottom {
            if self.sidebar.pending.len() >= MAX_INFLIGHT {
                break;
            }
            let path_ref = &self.sidebar.entries[index];
            if self.sidebar.pending.contains(path_ref) {
                continue;
            }
            // A file that failed to decode (or disappeared) is not retried on
            // every frame: the failure is remembered until its mtime changes
            // or the folder is re-read. A revalidation tick only re-stats the
            // file so a changed mtime can lift the block; it never retries a
            // decode while the mtime is unchanged.
            if !revalidate
                && (self.sidebar.thumbs.borrow().contains_key(path_ref)
                    || self.sidebar.failed.contains_key(path_ref))
            {
                continue;
            }
            let path = path_ref.clone();
            let Ok(modified) = std::fs::metadata(&path).and_then(|meta| meta.modified()) else {
                // The file vanished (or became unreadable) while cached: drop
                // the tile instead of keeping a thumbnail for a missing file.
                let previous = self.sidebar.thumbs.borrow_mut().remove(&path);
                if let Some((_, previous)) = previous {
                    release_images(vec![previous], cx);
                }
                self.sidebar.failed.insert(path, None);
                continue;
            };
            if self.sidebar.failed.get(&path) == Some(&Some(modified)) {
                continue;
            }
            let cached = self
                .sidebar
                .thumbs
                .borrow()
                .get(&path)
                .is_some_and(|(mtime, _)| *mtime == modified);
            if cached {
                continue;
            }
            if !self.sidebar.pending.insert(path.clone()) {
                continue;
            }
            // The old failure record is void now: a decode is in flight and
            // its callback will either remove the record or overwrite it with
            // the new mtime.
            self.sidebar.failed.remove(&path);
            self.sidebar.thumb_attempts = self.sidebar.thumb_attempts.wrapping_add(1);
            let background_path = path.clone();
            let task = cx
                .background_executor()
                .spawn_with_priority(Priority::Low, async move {
                    let document =
                        ImageDocument::load_thumbnail(&background_path, mode, thumb_pixels).ok()?;
                    let frame = document.first_render()?;
                    // Cover-size at the source aspect; the tile centre-crops
                    // it, so non-matching photos are never stretched.
                    let (iw, ih) = frame.size();
                    if iw == 0 || ih == 0 {
                        return None;
                    }
                    let scale =
                        (device_width as f32 / iw as f32).max(device_height as f32 / ih as f32);
                    let tw = ((iw as f32 * scale).round() as u32).max(1);
                    let th = ((ih as f32 * scale).round() as u32).max(1);
                    let resized = crate::resample::resize_frame_image(
                        &*frame,
                        tw,
                        th,
                        crate::resample::Resample::Smooth,
                    )?;
                    Some(gpu(&resized))
                });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    this.sidebar.pending.remove(&path);
                    if let Some(image) = result {
                        this.sidebar.failed.remove(&path);
                        let previous = this
                            .sidebar
                            .thumbs
                            .borrow_mut()
                            .insert(path, (modified, image));
                        if let Some((_, previous)) = previous {
                            release_images(vec![previous], cx);
                        }
                        cx.notify();
                    } else {
                        // Remember the failure so the next frames skip it.
                        this.sidebar.failed.insert(path, Some(modified));
                    }
                });
            })
            .detach();
        }
    }

    /// Thumbnail decode attempts so far. Used by UI tests to assert that a
    /// corrupt file is not retried on every frame.
    #[doc(hidden)]
    pub fn sidebar_thumbnail_attempts(&self) -> u64 {
        self.sidebar.thumb_attempts
    }

    /// Files whose thumbnail decode is currently marked as failed. Used by UI
    /// tests together with [`Self::sidebar_thumbnail_attempts`].
    #[doc(hidden)]
    pub fn sidebar_thumbnail_failures(&self) -> usize {
        self.sidebar.failed.len()
    }

    /// The left thumbnail strip, or None while disabled / without a folder.
    pub(super) fn render_sidebar(
        &self,
        settings: &RenderSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !settings.sidebar_enabled || self.sidebar.entries.is_empty() {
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

        let entries = self.sidebar.entries.clone();
        let thumbs = self.sidebar.thumbs.clone();
        let current = self.session.folder.as_ref().map(Folder::index).unwrap_or(0);
        let handle = self.sidebar.scroll.clone();
        let weak = cx.entity().downgrade();
        let count = entries.len();

        let list = gpui_kit::uniform_list("sidebar-thumbs", count, move |range, _window, _cx| {
            range
                .map(|index| {
                    let path = &entries[index];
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
                    let thumb = thumbs.borrow().get(path).map(|(_, image)| image.clone());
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
                    let name: SharedString = path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default()
                        .into();
                    tile = tile.tooltip(move |_, cx| {
                        cx.new(|_| crate::ui::title_bar::ControlTooltip { text: name.clone() })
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
            let windows = cx.global::<AppState>().main_windows.clone();
            for view in windows {
                view.update(cx, |_, cx| cx.notify());
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
