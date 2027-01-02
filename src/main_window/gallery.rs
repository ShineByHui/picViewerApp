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
    StatefulInteractiveElement, StripStats, Styled, StyledImage, ThumbRequest, ThumbStrip,
    ThumbSurface, base_scroll, color_mode, perceived_brightness, stats_callback,
};
use crate::folder::Folder;
use crate::gallery::{self, Move as GridMove};
use crate::theme::Palette;
use crate::thumbnail_cache::{ThumbOwner, ThumbnailCache};
use gpui_kit::{
    AnyElement, AppContext, Context, Keystroke, MouseButton, MouseDownEvent, ObjectFit, PinchEvent,
    Pixels, ScrollEvent, Size, Window, div, img, px, rgb,
};
use std::path::{Path, PathBuf};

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
/// Gold outline around the current image, matching the sidebar strip.
const CURRENT_COLOR: u32 = 0xE8BC55;

/// Per-window gallery state: entry snapshot, selection, thumbnail cache keys
/// and scroll position.
#[derive(Default)]
pub(super) struct GalleryController {
    pub(super) active: bool,
    pub(super) selected: Option<usize>,
    pub(super) strip: ThumbStrip,
    columns: usize,
    /// Folder cursor the selection followed; a change re-syncs selection.
    last_current: Option<usize>,
    /// False until the next sync after entering the gallery.
    synced: bool,
    /// Tile to highlight and scroll to once it appears in the listing (after
    /// undo restores a background-deleted file in the open grid).
    pub(super) pending_reveal: Option<PathBuf>,
}

impl GalleryController {
    pub(super) fn new(thumbs: ThumbnailCache, owner: ThumbOwner) -> Self {
        Self {
            strip: ThumbStrip::new(thumbs, owner),
            ..Self::default()
        }
    }

    /// Enter the grid; the next sync rebuilds keys, selection and range.
    fn open(&mut self) {
        self.active = true;
        self.synced = false;
        self.selected = None;
        self.last_current = None;
        self.strip.last_scrolled = None;
        self.strip.last_range = None;
        self.pending_reveal = None;
    }

    /// Leave the grid. Cached tiles and the entry snapshot stay warm so
    /// reopening is instant.
    fn close(&mut self) {
        self.active = false;
        self.synced = false;
        self.selected = None;
        self.last_current = None;
        self.strip.last_scrolled = None;
        self.strip.last_range = None;
        self.pending_reveal = None;
    }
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
            .and_then(|index| self.gallery.strip.entries.get(index).cloned())
    }

    /// A gallery tile was pressed: select it, or open it on double click.
    pub(super) fn gallery_tile_clicked(
        &mut self,
        index: usize,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        if index >= self.gallery.strip.entries.len() {
            return;
        }
        let changed = self.gallery.selected != Some(index);
        self.gallery.selected = Some(index);
        if open {
            self.open_gallery_selected(cx);
        } else {
            // Already on screen: no scroll needed.
            self.gallery.strip.last_scrolled = Some(index);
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
        let Some(path) = self.gallery.strip.entries.get(index).cloned() else {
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
        let len = self.gallery.strip.entries.len();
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
            let base = base_scroll(&self.gallery.strip.scroll);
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
            self.gallery.strip.last_scrolled = None;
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
            self.gallery.strip.last_range = None;
            return;
        }
        if !self.gallery.synced {
            self.gallery.synced = true;
            self.gallery.strip.last_range = None;
            self.gallery.strip.last_scrolled = None;
            self.gallery.last_current = None;
            self.gallery.strip.last_validation = None;
        }

        if self
            .gallery
            .strip
            .source_changed(dir, generation, len, first)
        {
            let dir_changed = self.gallery.strip.dir.as_deref() != dir;
            let network = match folder {
                Some(folder) if !folder.is_empty() => folder.is_network(),
                _ => self.session.load_on_network,
            };
            let entries: Vec<PathBuf> = match folder {
                Some(folder) => folder.entries().to_vec(),
                None => single.into_iter().map(Path::to_path_buf).collect(),
            };
            self.gallery
                .strip
                .install_entries(entries, dir, generation, network, cx);
            if dir_changed {
                // A different folder (or single-file view) starts on its
                // current image. A same-folder rescan keeps the highlighted
                // tile; if it disappeared, the selection match below clamps
                // it to the nearest surviving tile.
                self.gallery.last_current = None;
            }
        }
        // The folder cursor moved (navigation, reload, delete): selection
        // follows it so the grid always has a visible current item.
        let current = folder.map(Folder::index).unwrap_or(0);
        if self.gallery.last_current != Some(current) {
            self.gallery.last_current = Some(current);
            let next = current.min(len - 1);
            if self.gallery.selected != Some(next) {
                self.gallery.selected = Some(next);
                self.gallery.strip.last_scrolled = None;
                // Path-level commands and the native Open With list follow
                // the highlighted tile.
                self.publish_menu_state(cx);
            }
        }
        match self.gallery.selected {
            // No highlight yet: fall back to the viewer's current image.
            None => {
                self.gallery.selected = Some(current.min(len - 1));
                self.gallery.strip.last_scrolled = None;
                self.publish_menu_state(cx);
            }
            // The highlighted tile disappeared (deleted at the tail): stay on
            // the nearest surviving tile instead of jumping back to the
            // viewer's current image.
            Some(selected) if selected >= len => {
                self.gallery.selected = Some(len - 1);
                self.gallery.strip.last_scrolled = None;
                self.publish_menu_state(cx);
            }
            _ => {}
        }
        // An undo restored a file into this listing: put the highlight back
        // on it (without moving the viewer's current image) and let the
        // scroll block below bring its tile into view.
        if let Some(pending) = self.gallery.pending_reveal.clone()
            && let Some(index) = self.gallery.strip.index_of.get(&pending).copied()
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
            self.gallery.strip.last_range = None;
            self.gallery.strip.last_scrolled = None;
        }

        let mode = color_mode(cx);
        self.gallery.strip.ensure_mode(mode, cx);
        let ratio = window.scale_factor();
        let device = (GALLERY_TILE * ratio).round().max(1.0) as u32;
        self.gallery.strip.ensure_keys(mode, device);
        let thumb_pixels = crate::image_document::thumbnail_budget(device);

        let columns = self.gallery.columns.max(1);
        let rows = gallery::row_count(len, columns);
        let (row_top, row_bottom) = {
            let base = base_scroll(&self.gallery.strip.scroll);
            let viewport_height = base.bounds().size.height.as_f32();
            let offset = (-base.offset().y.as_f32()).max(0.0);
            gallery::visible_row_range(offset, viewport_height, ROW_HEIGHT, rows, OVERSCAN_ROWS)
        };
        let top = (row_top * columns).min(len);
        let bottom = (row_bottom * columns).min(len);

        let selected = self.gallery.selected;
        if self.gallery.strip.last_range != Some((top, bottom)) {
            self.gallery.strip.last_range = Some((top, bottom));
            let keep_from = row_top.saturating_sub(KEEP_MARGIN_ROWS) * columns;
            let keep_to = ((row_bottom + KEEP_MARGIN_ROWS) * columns).min(len);
            let mut pinned = vec![current];
            if let Some(selected) = selected {
                pinned.push(selected);
            }
            self.gallery
                .strip
                .retain_visible(keep_from, keep_to, &pinned, cx);
        }

        let selected = selected.unwrap_or(current.min(len - 1));
        self.gallery.strip.scroll_to(selected, selected / columns);

        let revalidate = self.gallery.strip.begin_validation(window, true);
        let paths = self
            .gallery
            .strip
            .paths_to_validate(top..bottom, revalidate);
        let request = ThumbRequest::new(
            self.gallery.strip.owner,
            mode,
            thumb_pixels,
            device,
            MissingTile::Drop,
        );
        self.spawn_thumb_stats(
            ThumbSurface::Gallery,
            paths,
            cx,
            stats_callback(
                StripStats {
                    slot: |this| &mut this.gallery.strip,
                    active: |this| this.gallery.active,
                    surface: ThumbSurface::Gallery,
                    windowed: true,
                },
                request,
            ),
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
        if !self.gallery.active || self.gallery.strip.entries.is_empty() {
            return None;
        }
        let columns = gallery::columns_for(
            viewport_size.width.as_f32(),
            GALLERY_TILE,
            GALLERY_GAP,
            GALLERY_PADDING,
        )
        .max(1);
        let keys = self.gallery.strip.keys.clone();
        let names = self.gallery.strip.names.clone();
        let thumbs = self.gallery.strip.thumbs.clone();
        let owner = self.gallery.strip.owner;
        let len = keys.len();
        let rows = gallery::row_count(len, columns);
        let selected = self.gallery.selected;
        let current = self.session.folder.as_ref().map(Folder::index).unwrap_or(0);
        let handle = self.gallery.strip.scroll.clone();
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
