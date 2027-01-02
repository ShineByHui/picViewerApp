//! Gallery (thumbnail grid) mode: browse a folder as a virtualised grid of
//! cover-cropped thumbnails, select with the mouse or arrow keys, and open the
//! selected image in the viewer with Enter, a double click, or `g` to return.
//!
//! The grid is an overlay inside the viewer viewport, drawn above the image,
//! sidebar, inspector and quick bar so those panels never need a second layout
//! pass. Thumbnails come from the shared [`ThumbnailCache`] under their own
//! owner and are decoded straight to the tile size (never full screen).

use super::sidebar::mix;
use super::{
    InteractiveElement, IntoElement, MainWindow, MissingTile, ParentElement, RenderSettings,
    StatefulInteractiveElement, Styled, StyledImage, ThumbBatch, ThumbRequest, ThumbSurface,
    color_mode, perceived_brightness, release_images, revalidation_due,
};
use crate::folder::Folder;
use crate::gallery::{self, Move as GridMove};
use crate::image_document::ColorSpaceMode;
use crate::theme::Palette;
use crate::thumbnail_cache::{ThumbKey, ThumbOwner, ThumbnailCache};
use gpui_kit::{
    AnyElement, AppContext, Context, Keystroke, MouseButton, MouseDownEvent, ObjectFit, PinchEvent,
    Pixels, ScrollEvent, SharedString, Size, Window, div, img, px, rgb,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Tile edge and spacing (logical pixels) shared by layout, cache keys and
/// rendering. Changing the tile size changes the device thumbnail size too.
const GALLERY_PADDING: f32 = 18.;
const GALLERY_GAP: f32 = 14.;
const GALLERY_TILE: f32 = 132.;
const LABEL_HEIGHT: f32 = 18.;
/// One row: top gap + tile + filename label.
const ROW_HEIGHT: f32 = GALLERY_TILE + LABEL_HEIGHT + GALLERY_GAP;
const TILE_RADIUS: f32 = 8.;
const TILE_BORDER: f32 = 2.;
/// Rows decoded ahead of the visible range.
const OVERSCAN_ROWS: usize = 2;
/// Rows of tiles kept beyond the visible range before eviction.
const KEEP_MARGIN_ROWS: usize = 4;
/// Concurrent thumbnail decodes for the gallery surface.
const MAX_INFLIGHT: usize = 4;
/// Same slow-volume gate as the sidebar: a revalidation batch slower than
/// this pauses periodic checks until focus returns or the folder changes.
const SLOW_REVALIDATION: Duration = Duration::from_secs(2);
/// Gold outline around the current image, matching the sidebar strip.
const CURRENT_COLOR: u32 = 0xE8BC55;

/// Per-window gallery state: entry snapshot, selection, thumbnail cache keys
/// and scroll position.
#[derive(Default)]
pub(super) struct GalleryController {
    pub(super) active: bool,
    pub(super) selected: Option<usize>,
    thumbs: ThumbnailCache,
    owner: ThumbOwner,
    entries: Rc<Vec<PathBuf>>,
    index_of: HashMap<PathBuf, usize>,
    keys: Rc<Vec<ThumbKey>>,
    names: Rc<Vec<SharedString>>,
    key_mode: Option<ColorSpaceMode>,
    key_device: u32,
    dir: Option<PathBuf>,
    generation: u64,
    mode: Option<ColorSpaceMode>,
    columns: usize,
    pub(super) scroll: gpui_kit::UniformListScrollHandle,
    /// Last visible entry range fed to the cache, as `(top, bottom)`.
    last_range: Option<(usize, usize)>,
    /// Entry index the list was last scrolled to.
    last_scrolled: Option<usize>,
    /// Folder cursor the selection followed; a change re-syncs selection.
    last_current: Option<usize>,
    last_validation: Option<Instant>,
    was_window_active: bool,
    network: bool,
    slow_volume: bool,
    /// False until the next sync after entering the gallery.
    synced: bool,
    /// Tile to highlight and scroll to once it appears in the listing (after
    /// undo restores a background-deleted file in the open grid).
    pub(super) pending_reveal: Option<PathBuf>,
    pub(super) batch: ThumbBatch,
}

impl GalleryController {
    pub(super) fn new(thumbs: ThumbnailCache, owner: ThumbOwner) -> Self {
        Self {
            thumbs,
            owner,
            ..Self::default()
        }
    }

    /// Enter the grid; the next sync rebuilds keys, selection and range.
    fn open(&mut self) {
        self.active = true;
        self.synced = false;
        self.selected = None;
        self.last_current = None;
        self.last_scrolled = None;
        self.last_range = None;
        self.pending_reveal = None;
    }

    /// Leave the grid. Cached tiles and the entry snapshot stay warm so
    /// reopening is instant.
    fn close(&mut self) {
        self.active = false;
        self.synced = false;
        self.selected = None;
        self.last_current = None;
        self.last_scrolled = None;
        self.last_range = None;
        self.pending_reveal = None;
    }

    fn invalidate_keys(&mut self) {
        self.key_mode = None;
    }

    /// Rebuild per-entry thumbnail keys and display names after the folder,
    /// working color mode or tile device size changed.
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
}

/// The plain scroll handle inside a uniform list handle.
fn base_scroll(handle: &gpui_kit::UniformListScrollHandle) -> gpui_kit::ScrollHandle {
    handle.0.borrow().base_handle.clone()
}

impl MainWindow {
    /// Toggle gallery mode. Does nothing when there is no folder or file to
    /// show (empty guide window / clipboard-only image).
    pub(super) fn toggle_gallery(&mut self, cx: &mut Context<Self>) {
        if self.gallery.active {
            self.close_gallery(cx);
            return;
        }
        // Culling is its own modal review; leave it before opening the grid.
        if self.culling.active {
            return;
        }
        let has_entries = self
            .session
            .folder
            .as_ref()
            .is_some_and(|folder| !folder.is_empty())
            || self.session.file_path().is_some();
        if !has_entries {
            return;
        }
        self.stop_slideshow(cx);
        self.context_menu = None;
        if self.compare.active {
            self.close_compare(cx);
        }
        self.gallery.open();
        self.publish_menu_state(cx);
        cx.notify();
    }

    /// Leave gallery mode and return to the single-image view.
    pub(super) fn close_gallery(&mut self, cx: &mut Context<Self>) {
        if !self.gallery.active {
            return;
        }
        self.gallery.close();
        self.publish_menu_state(cx);
        cx.notify();
    }

    /// Highlighted gallery tile while the grid is open.
    ///
    /// Single-file commands (Delete) use this as their target instead of the
    /// viewer's current file, so the keyboard acts on the tile the accent
    /// border highlights rather than on whatever sits under the overlay.
    pub(super) fn gallery_selected_path(&self) -> Option<PathBuf> {
        if !self.gallery.active {
            return None;
        }
        self.gallery
            .selected
            .and_then(|index| self.gallery.entries.get(index).cloned())
    }

    /// A gallery tile was pressed: select it, or open it on double click.
    pub(super) fn gallery_tile_clicked(
        &mut self,
        index: usize,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        if index >= self.gallery.entries.len() {
            return;
        }
        let changed = self.gallery.selected != Some(index);
        self.gallery.selected = Some(index);
        if open {
            self.open_gallery_selected(cx);
        } else {
            // Already on screen: no scroll needed.
            self.gallery.last_scrolled = Some(index);
            if changed {
                // Path-level commands and the native Open With list follow
                // the highlighted tile.
                self.publish_menu_state(cx);
            }
            cx.notify();
        }
    }

    /// Open the selected gallery entry in the viewer and leave the grid.
    pub(super) fn open_gallery_selected(&mut self, cx: &mut Context<Self>) {
        if !self.gallery.active {
            return;
        }
        let Some(index) = self.gallery.selected else {
            return;
        };
        let Some(path) = self.gallery.entries.get(index).cloned() else {
            return;
        };
        if let Some(folder) = self.session.folder.as_mut() {
            folder.select(&path);
        }
        self.stop_slideshow(cx);
        self.gallery.close();
        self.publish_menu_state(cx);
        self.open_path(path, false, cx);
        cx.notify();
    }

    /// App-level keystroke interceptor: gallery keys win over the viewer's
    /// action bindings, matching the menu/finder interceptors. Returns true
    /// when the key was consumed.
    pub(crate) fn handle_gallery_key(
        &mut self,
        keystroke: &Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.context_menu.is_some() || self.chrome.menu_bar.is_some() {
            return false;
        }
        if keystroke.modifiers.modified() {
            return false;
        }
        let key = keystroke.key.as_str();
        if key == "g" {
            // `g` toggles the grid from the viewer as well.
            let has_entries = self.gallery.active
                || self
                    .session
                    .folder
                    .as_ref()
                    .is_some_and(|folder| !folder.is_empty())
                || self.session.file_path().is_some();
            if !has_entries {
                return false;
            }
            self.toggle_gallery(cx);
            return true;
        }
        if !self.gallery.active {
            return false;
        }
        match key {
            "escape" => {
                self.close_gallery(cx);
                true
            }
            "enter" | "return" => {
                self.open_gallery_selected(cx);
                true
            }
            "left" | "right" | "up" | "down" | "home" | "end" | "pageup" | "pagedown" => {
                self.move_gallery_selection(key, cx)
            }
            _ => false,
        }
    }

    fn move_gallery_selection(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let len = self.gallery.entries.len();
        if len == 0 {
            return false;
        }
        let step = match key {
            "left" => GridMove::Left,
            "right" => GridMove::Right,
            "up" => GridMove::Up,
            "down" => GridMove::Down,
            "home" => GridMove::Home,
            "end" => GridMove::End,
            "pageup" => GridMove::PageUp,
            "pagedown" => GridMove::PageDown,
            _ => return false,
        };
        let columns = self.gallery.columns.max(1);
        let current = self.gallery.selected.unwrap_or(0).min(len - 1);
        let visible_rows = {
            let base = base_scroll(&self.gallery.scroll);
            let height = base.bounds().size.height.as_f32();
            if height > 0.0 {
                ((height / ROW_HEIGHT).floor() as usize).max(1)
            } else {
                1
            }
        };
        let next = gallery::move_selection(current, step, columns, len, visible_rows);
        if self.gallery.selected != Some(next) {
            self.gallery.selected = Some(next);
            self.gallery.last_scrolled = None;
            // Keep the path-command target (and native Open With list) in
            // sync with the highlighted tile.
            self.publish_menu_state(cx);
            cx.notify();
        }
        true
    }

    /// Keep the gallery's entry snapshot and visible tiles in sync with the
    /// folder and the scroll position. Mirrors the sidebar's cache feeding:
    /// background stat batches only, no filesystem calls on the UI thread.
    pub(super) fn sync_gallery(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.gallery.active {
            return;
        }
        let folder = self.session.folder.as_ref();
        let single = self.session.file_path();
        let (dir, generation, len, first) = match folder {
            Some(folder) if !folder.is_empty() => (
                Some(folder.dir.as_path()),
                self.session.folder_scan.revision,
                folder.len(),
                folder.entries().first().map(PathBuf::as_path),
            ),
            _ => match single {
                Some(path) => (path.parent(), 0, 1, Some(path)),
                None => (None, 0, 0, None),
            },
        };
        if len == 0 {
            // The folder emptied (or the file closed) while the grid was open:
            // leave the grid quietly; the viewer takes over next frame.
            self.gallery.active = false;
            self.gallery.synced = false;
            self.gallery.selected = None;
            self.gallery.last_range = None;
            return;
        }
        if !self.gallery.synced {
            self.gallery.synced = true;
            self.gallery.last_range = None;
            self.gallery.last_scrolled = None;
            self.gallery.last_current = None;
            self.gallery.last_validation = None;
        }

        let dir_changed = self.gallery.dir.as_deref() != dir;
        let identity_changed = dir_changed
            || self.gallery.generation != generation
            || self.gallery.entries.len() != len
            || self.gallery.entries.first().map(PathBuf::as_path) != first;
        if identity_changed {
            if dir_changed {
                let images = self.gallery.thumbs.clear_owner(self.gallery.owner);
                if !images.is_empty() {
                    release_images(images, cx);
                }
            }
            let entries: Vec<PathBuf> = match folder {
                Some(folder) => folder.entries().to_vec(),
                None => single.into_iter().map(Path::to_path_buf).collect(),
            };
            self.gallery.index_of = entries
                .iter()
                .enumerate()
                .map(|(index, path)| (path.clone(), index))
                .collect();
            self.gallery.entries = Rc::new(entries);
            self.gallery.invalidate_keys();
            self.gallery.thumbs.clear_failures_owner(self.gallery.owner);
            self.gallery.dir = dir.map(Path::to_path_buf);
            self.gallery.network = match folder {
                Some(folder) if !folder.is_empty() => folder.is_network(),
                _ => self.session.load_on_network,
            };
            self.gallery.generation = generation;
            self.gallery.last_range = None;
            if dir_changed {
                // A different folder (or single-file view) starts on its
                // current image. A same-folder rescan keeps the highlighted
                // tile; if it disappeared, the selection match below clamps
                // it to the nearest surviving tile.
                self.gallery.last_current = None;
            }
            self.gallery.slow_volume = false;
        }
        // The folder cursor moved (navigation, reload, delete): selection
        // follows it so the grid always has a visible current item.
        let current = folder.map(Folder::index).unwrap_or(0);
        if self.gallery.last_current != Some(current) {
            self.gallery.last_current = Some(current);
            let next = current.min(len - 1);
            if self.gallery.selected != Some(next) {
                self.gallery.selected = Some(next);
                self.gallery.last_scrolled = None;
                // Path-level commands and the native Open With list follow
                // the highlighted tile.
                self.publish_menu_state(cx);
            }
        }
        match self.gallery.selected {
            // No highlight yet: fall back to the viewer's current image.
            None => {
                self.gallery.selected = Some(current.min(len - 1));
                self.gallery.last_scrolled = None;
                self.publish_menu_state(cx);
            }
            // The highlighted tile disappeared (deleted at the tail): stay on
            // the nearest surviving tile instead of jumping back to the
            // viewer's current image.
            Some(selected) if selected >= len => {
                self.gallery.selected = Some(len - 1);
                self.gallery.last_scrolled = None;
                self.publish_menu_state(cx);
            }
            _ => {}
        }
        // An undo restored a file into this listing: put the highlight back
        // on it (without moving the viewer's current image) and let the
        // scroll block below bring its tile into view.
        if let Some(pending) = self.gallery.pending_reveal.clone()
            && let Some(index) = self.gallery.index_of.get(&pending).copied()
        {
            self.gallery.pending_reveal = None;
            if self.gallery.selected != Some(index) {
                self.gallery.selected = Some(index);
                self.publish_menu_state(cx);
            }
        }
        let width = self
            .chrome
            .last_viewport_size
            .map(|(width, _)| width)
            .unwrap_or(0.0);
        let columns = gallery::columns_for(width, GALLERY_TILE, GALLERY_GAP, GALLERY_PADDING);
        if self.gallery.columns != columns {
            self.gallery.columns = columns;
            self.gallery.last_range = None;
            self.gallery.last_scrolled = None;
        }

        let mode = color_mode(cx);
        if self.gallery.mode != Some(mode) {
            let images = self.gallery.thumbs.clear_owner(self.gallery.owner);
            release_images(images, cx);
            self.gallery.mode = Some(mode);
            self.gallery.last_validation = None;
            self.gallery.last_range = None;
        }
        let ratio = window.scale_factor();
        let device = (GALLERY_TILE * ratio).round().max(1.0) as u32;
        self.gallery.ensure_keys(mode, device);
        let thumb_pixels = crate::image_document::thumbnail_budget(device);

        let columns = self.gallery.columns.max(1);
        let rows = gallery::row_count(len, columns);
        let base = base_scroll(&self.gallery.scroll);
        let viewport_height = base.bounds().size.height.as_f32();
        let offset = (-base.offset().y.as_f32()).max(0.0);
        let (row_top, row_bottom) =
            gallery::visible_row_range(offset, viewport_height, ROW_HEIGHT, rows, OVERSCAN_ROWS);
        let top = (row_top * columns).min(len);
        let bottom = (row_bottom * columns).min(len);

        if self.gallery.last_range != Some((top, bottom)) {
            self.gallery.last_range = Some((top, bottom));
            let keep_from = row_top.saturating_sub(KEEP_MARGIN_ROWS) * columns;
            let keep_to = ((row_bottom + KEEP_MARGIN_ROWS) * columns).min(len);
            let selected = self.gallery.selected;
            let index_of = &self.gallery.index_of;
            let images = self.gallery.thumbs.retain_owner(self.gallery.owner, |key| {
                index_of.get(&key.path).is_none_or(|index| {
                    *index == current
                        || selected == Some(*index)
                        || (*index >= keep_from && *index < keep_to)
                })
            });
            self.gallery
                .thumbs
                .retain_failures_owner(self.gallery.owner, |key| {
                    index_of.get(&key.path).is_some_and(|index| {
                        *index == current
                            || selected == Some(*index)
                            || (*index >= keep_from && *index < keep_to)
                    })
                });
            if !images.is_empty() {
                release_images(images, cx);
            }
        }

        let selected = self.gallery.selected.unwrap_or(current.min(len - 1));
        if self.gallery.last_scrolled != Some(selected) {
            let strategy = if self.gallery.last_scrolled.is_none() {
                gpui_kit::ScrollStrategy::Center
            } else {
                gpui_kit::ScrollStrategy::Nearest
            };
            self.gallery
                .scroll
                .scroll_to_item(selected / columns, strategy);
            self.gallery.last_scrolled = Some(selected);
        }

        let active = window.is_window_active();
        let focus_gained = active && !self.gallery.was_window_active;
        self.gallery.was_window_active = active;
        if focus_gained {
            self.gallery.slow_volume = false;
        }
        let now = Instant::now();
        let revalidate = !self.gallery.network
            && !self.gallery.slow_volume
            && revalidation_due(focus_gained, self.gallery.last_validation, now);
        if revalidate {
            self.gallery.last_validation = Some(now);
        }
        let thumbs = self.gallery.thumbs.clone();
        let keys = self.gallery.keys.clone();
        let owner = self.gallery.owner;
        let mut paths = Vec::new();
        if revalidate {
            paths.extend(self.gallery.entries[top..bottom].iter().cloned());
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
            ThumbSurface::Gallery,
            paths,
            cx,
            move |this, cx, stats, elapsed| {
                if !this.gallery.active || this.gallery.mode != Some(request.mode) {
                    return;
                }
                if elapsed >= SLOW_REVALIDATION {
                    this.gallery.slow_volume = true;
                    crate::log_debug!(
                        "gallery mtime checks took {elapsed:?}; pausing periodic checks"
                    );
                }
                for (path, modified) in stats {
                    let Some(index) = this.gallery.index_of.get(&path).copied() else {
                        continue;
                    };
                    if this
                        .gallery
                        .last_range
                        .is_none_or(|(top, bottom)| index < top || index >= bottom)
                    {
                        continue;
                    }
                    if this.gallery.thumbs.pending_len(request.owner) >= MAX_INFLIGHT {
                        break;
                    }
                    let key = ThumbKey::new(path, request.mode, request.device, request.device);
                    this.pump_thumbnail_at(&thumbs, key, request, modified, cx);
                }
            },
        );
    }

    /// The full-viewport thumbnail grid overlay, or None while not in gallery
    /// mode. Drawn last inside the viewer viewport so it covers the image,
    /// sidebar, inspector and quick bar without changing their layout.
    pub(super) fn render_gallery(
        &self,
        settings: &RenderSettings,
        viewport_size: Size<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.gallery.active || self.gallery.entries.is_empty() {
            return None;
        }
        let columns = gallery::columns_for(
            viewport_size.width.as_f32(),
            GALLERY_TILE,
            GALLERY_GAP,
            GALLERY_PADDING,
        )
        .max(1);
        let keys = self.gallery.keys.clone();
        let names = self.gallery.names.clone();
        let thumbs = self.gallery.thumbs.clone();
        let owner = self.gallery.owner;
        let len = keys.len();
        let rows = gallery::row_count(len, columns);
        let selected = self.gallery.selected;
        let current = self.session.folder.as_ref().map(Folder::index).unwrap_or(0);
        let handle = self.gallery.scroll.clone();
        let weak = cx.entity().downgrade();
        let accent = Palette::for_window(window).accent;
        let bright = perceived_brightness(settings.background) > 0.5;
        let panel_bg = if bright {
            mix(settings.background, 0x000000, 0.07)
        } else {
            mix(settings.background, 0xFFFFFF, 0.035)
        };
        let placeholder = if bright { 0x00000014 } else { 0xFFFFFF1F };
        let hover_border = if bright { 0x00000055 } else { 0xFFFFFF55 };
        let label_color = if bright { 0x3A3A3F } else { 0xBFBFC4 };
        let selected_label = if bright { 0x000000 } else { 0xFFFFFF };

        let list = gpui_kit::uniform_list("gallery-grid", rows, move |range, _window, _cx| {
            range
                .map(|row| {
                    let mut row_div = div()
                        .w_full()
                        .h(px(ROW_HEIGHT))
                        .flex()
                        .flex_row()
                        .items_start()
                        .justify_start()
                        .gap(px(GALLERY_GAP))
                        .px(px(GALLERY_PADDING))
                        .pt(px(GALLERY_GAP));
                    for column in 0..columns {
                        let index = row * columns + column;
                        if index >= len {
                            break;
                        }
                        let weak = weak.clone();
                        let is_selected = selected == Some(index);
                        let is_current = index == current;
                        let mut tile = div()
                            .id(("gallery-tile", index as u64))
                            .w(px(GALLERY_TILE))
                            .h(px(GALLERY_TILE))
                            .rounded(px(TILE_RADIUS))
                            .overflow_hidden()
                            .bg(gpui_kit::rgba(placeholder))
                            .border(px(TILE_BORDER))
                            .border_color(if is_selected {
                                gpui_kit::rgba((accent << 8) | 0xFF)
                            } else if is_current {
                                rgb(CURRENT_COLOR)
                            } else {
                                gpui_kit::rgba(0x00000000)
                            })
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                move |event: &MouseDownEvent, _window, cx| {
                                    cx.stop_propagation();
                                    if let Some(entity) = weak.upgrade() {
                                        entity.update(cx, |this, cx| {
                                            this.gallery_tile_clicked(
                                                index,
                                                event.click_count >= 2,
                                                cx,
                                            );
                                        });
                                    }
                                },
                            );
                        if !is_selected && !is_current {
                            tile = tile.hover(move |style| {
                                style.border_color(gpui_kit::rgba(hover_border))
                            });
                        }
                        if let Some(image) = thumbs.get(owner, &keys[index]) {
                            tile = tile.child(img(image).size_full().object_fit(ObjectFit::Cover));
                        }
                        let tip_names = names.clone();
                        tile = tile.tooltip(move |_, cx| {
                            cx.new(|_| crate::ui::title_bar::ControlTooltip {
                                text: tip_names[index].clone(),
                            })
                            .into()
                        });
                        let label = div()
                            .w(px(GALLERY_TILE))
                            .h(px(LABEL_HEIGHT))
                            .flex()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .text_size(px(11.))
                            .text_color(rgb(if is_selected {
                                selected_label
                            } else {
                                label_color
                            }))
                            .child(names[index].clone());
                        row_div = row_div.child(
                            div()
                                .w(px(GALLERY_TILE))
                                .flex()
                                .flex_col()
                                .child(tile)
                                .child(label),
                        );
                    }
                    row_div.into_any_element()
                })
                .collect::<Vec<AnyElement>>()
        })
        .track_scroll(&handle)
        .size_full()
        .pb(px(GALLERY_GAP));

        Some(
            div()
                .id("gallery-overlay")
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .size_full()
                .bg(rgb(crate::theme::display_color(window, panel_bg)))
                // Clicks, wheel and pinch on the grid must not pan or zoom the
                // viewer underneath it.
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
                .on_pinch(cx.listener(|_, _: &PinchEvent, _, cx| {
                    cx.stop_propagation();
                }))
                .child(list)
                .into_any_element(),
        )
    }
}
