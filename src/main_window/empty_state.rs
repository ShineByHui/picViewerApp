//! Picview-style guide page shown while no image is open: app icon, drop
//! hint, supported formats, open / default-viewer actions, a preferences
//! entry and a strip of recent-file thumbnails.

use super::sidebar::TILE_RADIUS;

use super::{
    InteractiveElement, IntoElement, MainWindow, MissingTile, ParentElement, RenderSettings,
    Styled, StyledImage, ThumbBatch, ThumbRequest, ThumbSurface, color_mode, menu_bar,
    perceived_brightness, release_images, revalidation_due,
};
use crate::actions::{ClearRecents, Open, Settings};
use crate::app_state;
use crate::frame_bridge::gpu;
use crate::image_document::{ColorSpaceMode, ImageDocument};
use crate::theme::Palette;
use crate::thumbnail_cache::{ThumbKey, ThumbOwner, ThumbnailCache};
use gpui_kit::{
    AnyElement, Context, MouseButton, MouseDownEvent, ObjectFit, RenderImage, Window, div, img, px,
    rgb,
};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

// Sized against the guide window: the icon takes about a quarter of the width
// (Picview's 128 in a 544-wide window is the same share), the tiles stay small
// enough for ten of them to read as a strip rather than thumbnails. The guide
// window is 40% of the display on each axis, so on a short screen these shrink
// with the content area instead of pushing the recent strip out of the frame.
const ICON_SIZE: f32 = 96.;
const ICON_MIN_SIZE: f32 = 56.;
const THUMB_SIZE: f32 = 52.;
const THUMB_MIN_SIZE: f32 = 32.;
const RECENT_LIMIT: usize = 10;

/// Recent-file thumbnail cache for the empty state.
#[derive(Default)]
pub(super) struct EmptyStateController {
    thumbs: ThumbnailCache,
    owner: ThumbOwner,
    /// Recent list seen on the previous sync; a change resets failures and
    /// rebuilds the folder-grouped strip.
    last_recents: Vec<crate::settings::RecentFile>,
    /// Folder-grouped recents handed to render; rebuilt only when the list
    /// changes so a repaint does not re-group and re-allocate it.
    grouped: Vec<crate::settings::RecentFile>,
    /// Paths the sync loop feeds to the thumbnail cache.
    paths: Vec<PathBuf>,
    /// Thumbnail keys and click targets for `paths`, rebuilt only when the
    /// recent list, color mode or tile size changes. Render indexes these
    /// instead of building a `ThumbKey` and cloning a `PathBuf` per tile per
    /// frame.
    keys: Rc<Vec<ThumbKey>>,
    open_paths: Rc<Vec<PathBuf>>,
    key_mode: Option<ColorSpaceMode>,
    key_device: u32,
    /// Last time cached mtimes were checked against the filesystem.
    last_validation: Option<Instant>,
    /// Whether the window was active on the previous sync.
    was_active: bool,
    /// Color mode the cached tiles were decoded with; a change drops them.
    mode: Option<ColorSpaceMode>,
    /// Background mtime checks for the strip; see `spawn_thumb_stats`.
    pub(super) batch: ThumbBatch,
}

impl EmptyStateController {
    pub(super) fn new(thumbs: ThumbnailCache, owner: ThumbOwner) -> Self {
        Self {
            thumbs,
            owner,
            ..Self::default()
        }
    }

    /// Drop the precomputed keys. Call this whenever `paths` is replaced,
    /// including a same-length list, so the next [`Self::ensure_keys`] rebuilds.
    fn invalidate_keys(&mut self) {
        self.key_mode = None;
    }

    /// Rebuild the per-path thumbnail keys and click targets after the recent
    /// list, the working color mode or the device tile size changed.
    fn ensure_keys(&mut self, mode: ColorSpaceMode, device: u32) {
        if self.key_mode == Some(mode) && self.key_device == device {
            return;
        }
        self.keys = Rc::new(
            self.paths
                .iter()
                .map(|path| ThumbKey::new(path, mode, device, device))
                .collect(),
        );
        self.open_paths = Rc::new(self.paths.clone());
        self.key_mode = Some(mode);
        self.key_device = device;
    }
}

/// The bundled app icon, decoded and downscaled once per process and color
/// mode. Goes through the same decode pipeline as any other image so the
/// pixels land in the window's working space (Display P3 on macOS); uploading
/// raw sRGB bytes into the P3-tagged layer would shift the icon's colours.
fn app_icon(mode: ColorSpaceMode) -> Option<Arc<RenderImage>> {
    thread_local! {
        static ICON: RefCell<Option<(ColorSpaceMode, Arc<RenderImage>)>> = const { RefCell::new(None) };
    }
    ICON.with(|cell| {
        if let Some((cached_mode, icon)) = cell.borrow().as_ref()
            && *cached_mode == mode
        {
            return Some(icon.clone());
        }
        let document = ImageDocument::load_from_bytes(
            Path::new("icon.png"),
            include_bytes!("../../assets/icon.png"),
            mode,
        )
        .ok()?;
        let frame = document.first_render()?;
        let resized = crate::resample::resize_frame_image(
            &*frame,
            256,
            256,
            crate::resample::Resample::Smooth,
        )?;
        let icon = gpu(&resized);
        *cell.borrow_mut() = Some((mode, icon.clone()));
        Some(icon)
    })
}

/// One entry per folder: the most recently opened file of each folder, with
/// folders ordered by their latest activity. The raw per-file open order
/// would flood the strip with a single folder.
fn grouped_recents(recents: &[crate::settings::RecentFile]) -> Vec<crate::settings::RecentFile> {
    let mut seen = HashSet::new();
    let mut grouped = Vec::new();
    for recent in recents {
        let parent = Path::new(&recent.path)
            .parent()
            .map(|parent| parent.to_path_buf())
            .unwrap_or_default();
        if seen.insert(parent) {
            grouped.push(recent.clone());
            if grouped.len() >= RECENT_LIMIT {
                break;
            }
        }
    }
    grouped
}

/// Top offset of the preferences slot on the guide page.
///
/// The slot keeps a fixed 8px margin below the page's top edge; `bar_overlay`
/// is the height of the title / menu bars when they float over the page
/// instead of taking layout space above it (macOS), and is zero when they are
/// stacked above it (Windows, Linux) or not drawn at all.
fn settings_slot_inset(bar_overlay: f32) -> f32 {
    8. + bar_overlay
}

/// Tile size and visible count for the recent strip.
///
/// The strip never scrolls and never resizes a tile: a clipped or shrunken tile
/// loses its square proportion (and its corner radius at the cut edge). Tiles
/// keep `preferred`; when the row cannot hold every entry, it shows as many
/// whole tiles as fit.
fn recent_strip_layout(available: f32, count: usize, preferred: f32) -> (f32, usize) {
    const STRIP_GAP: f32 = 8.;
    if count == 0 {
        return (preferred, 0);
    }
    let fit = ((available + STRIP_GAP) / (preferred + STRIP_GAP))
        .floor()
        .max(1.) as usize;
    (preferred, count.min(RECENT_LIMIT).min(fit))
}

impl MainWindow {
    /// Decode thumbnails for the recent files shown on the guide page.
    pub(super) fn sync_empty_state(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.session.document.is_some() {
            return;
        }
        let recents_empty = app_state::state(cx).prefs.recents.is_empty();
        let owner = self.empty_state.owner;
        let mode = color_mode(cx);
        // Tiles decoded for another color mode are not interchangeable.
        if self.empty_state.mode != Some(mode) {
            let images = self.empty_state.thumbs.clear_owner(owner);
            release_images(images, cx);
            self.empty_state.mode = Some(mode);
            self.empty_state.last_validation = None;
        }
        if recents_empty {
            if !self.empty_state.paths.is_empty() {
                let images = self.empty_state.thumbs.clear_owner(owner);
                release_images(images, cx);
            }
            self.empty_state.last_recents.clear();
            self.empty_state.grouped.clear();
            self.empty_state.paths.clear();
            self.empty_state.invalidate_keys();
            self.empty_state.batch.reset();
            return;
        }
        // Compare before cloning: this runs every frame while the guide page
        // is up, and the recent list usually has not changed.
        if app_state::state(cx).prefs.recents != self.empty_state.last_recents {
            let recents = app_state::state(cx).prefs.recents.clone();
            self.empty_state.last_recents = recents;
            self.empty_state.grouped = grouped_recents(&self.empty_state.last_recents);
            self.empty_state.paths = self
                .empty_state
                .grouped
                .iter()
                .map(|recent| PathBuf::from(&recent.path))
                .collect();
            // A different list can have the same length: force a key rebuild.
            self.empty_state.invalidate_keys();
            self.empty_state.thumbs.clear_failures_owner(owner);
        }
        let device = (THUMB_SIZE * window.scale_factor()).round().max(1.0) as u32;
        self.empty_state.ensure_keys(mode, device);
        // Same rule as the sidebar strip: decode at tile size, not full size.
        let thumb_pixels = crate::image_document::thumbnail_budget(device);
        // The page lists at most ten paths, but history can point at network
        // shares: check them on focus or the revalidation tick only, and always
        // off the UI thread. A slow share then costs interface latency in the
        // background instead of a frozen first frame.
        let active = window.is_window_active();
        let focus_gained = active && !self.empty_state.was_active;
        self.empty_state.was_active = active;
        let now = Instant::now();
        let revalidate = revalidation_due(focus_gained, self.empty_state.last_validation, now);
        if revalidate {
            self.empty_state.last_validation = Some(now);
        }
        let thumbs = self.empty_state.thumbs.clone();
        let keys = self.empty_state.keys.clone();
        let mut paths = Vec::new();
        for key in keys.iter() {
            if revalidate || !thumbs.trust_without_stat(owner, key) {
                paths.push(key.path.clone());
            }
        }
        let request = ThumbRequest::new(owner, mode, thumb_pixels, device, MissingTile::Keep);
        self.spawn_thumb_stats(
            ThumbSurface::Guide,
            paths,
            cx,
            move |this, cx, stats, _elapsed| {
                // The working color space changed while the batch ran.
                if this.empty_state.mode != Some(request.mode) {
                    return;
                }
                for (path, modified) in stats {
                    let key = ThumbKey::new(path, request.mode, request.device, request.device);
                    this.pump_thumbnail_at(&thumbs, key, request, modified, cx);
                }
            },
        );
    }

    /// The guide page filling the viewer while no image is open.
    pub(super) fn render_empty_state(
        &self,
        settings: &RenderSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::for_window(window);
        // The page sits on the viewer background, which the user can set to
        // any colour; pick ink by its brightness like the viewer chrome does.
        let bright = perceived_brightness(settings.background) > 0.5;
        let ink = if bright { 0x000000 } else { 0xFFFFFF };
        let muted = if bright { 0x5A5A5F } else { 0xA8A8AD };
        // The guide window is a share of the display, so a short screen leaves
        // less room for the page. Scale the two fixed-size pieces with what is
        // actually available; otherwise the recent strip is cut off.
        let top_inset = crate::ui::title_bar::main_inset(window, settings.hide_titlebar)
            + menu_bar::inset(settings.menu_bar_enabled);
        let content_height =
            (window.bounds().size.height.as_f32() - top_inset).clamp(120., f32::MAX);
        let icon_size = (content_height * 0.30).clamp(ICON_MIN_SIZE, ICON_SIZE);
        let thumb_size = (content_height * 0.12).clamp(THUMB_MIN_SIZE, THUMB_SIZE);

        let mut center = div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(7.))
            .px(px(24.));
        if let Some(icon) = app_icon(color_mode(cx)) {
            center = center.child(img(icon).size(px(icon_size)).object_fit(ObjectFit::Contain));
        }
        center = center
            .child(
                div()
                    .text_size(px(19.))
                    .font_weight(gpui_kit::FontWeight::BOLD)
                    .text_color(rgb(ink))
                    .child(crate::i18n::t("Drop files here")),
            )
            .child(
                div()
                    .max_w(px(430.))
                    .text_size(px(13.))
                    .text_color(rgb(muted))
                    .text_center()
                    .child(crate::i18n::t(
                        "Supports JPG, PNG, GIF, WEBP, SVG, HEIC, AVIF and more.",
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .mt(px(6.))
                    .child(crate::ui::widgets::button(
                        cx,
                        "empty-open",
                        crate::i18n::t("Choose File to Open"),
                        false,
                        true,
                        palette,
                        |_, window, cx| {
                            window.dispatch_action(Box::new(Open), cx);
                        },
                    )),
            );

        // Where the page's top edge sits depends on whether the bars are
        // stacked above the content or floated over it, not on the platform
        // name:
        //
        // - Windows and Linux lay the title bar and menu bar out as flex
        //   siblings above the viewport, so the page already starts below them
        //   and the slot is measured from the content area's top edge.
        // - macOS keeps the native titlebar transparent and floats the
        //   self-drawn bar over a full-bleed page, so the viewport starts at
        //   the window's top edge. Without the inset the button sits inside
        //   the floating bar (obscured by its tint and buttons).
        //
        // `glass_enabled` is the same condition `view.rs` uses to decide
        // between stacking and overlaying, so the two layouts cannot drift
        // apart; it also covers the hidden-titlebar and full-screen cases
        // where no bar is drawn at all.
        let bar_overlay = if crate::ui::title_bar::glass_enabled(window, settings.hide_titlebar) {
            top_inset
        } else {
            0.
        };
        let settings_slot = div()
            .absolute()
            .top(px(settings_slot_inset(bar_overlay)))
            .right(px(12.))
            .child(crate::ui::widgets::button(
                cx,
                "empty-preferences",
                crate::i18n::t("Settings"),
                false,
                true,
                palette,
                |_, window, cx| {
                    window.dispatch_action(Box::new(Settings), cx);
                },
            ));

        let mut page = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(center)
            .child(settings_slot);

        if !self.empty_state.grouped.is_empty() {
            // Reference: the clear pill sits on the plain page background
            // above the tinted thumbnail band, with a single-layer tint.
            page = page.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .px(px(10.))
                    .pb(px(3.))
                    .child(
                        div()
                            .id("empty-clear-recents")
                            .flex_none()
                            .self_start()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(gpui_kit::rgba(if bright { 0x00000014 } else { 0xFFFFFF1F }))
                            .text_size(px(11.))
                            .text_color(rgb(ink))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|_, _: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    window.dispatch_action(Box::new(ClearRecents), cx);
                                }),
                            )
                            .child(crate::i18n::t("Clear Recents")),
                    ),
            );
            // Fit whole tiles instead of scrolling: a clipped tile shows a cut
            // edge with no corner radius, and a shrunken one loses its square
            // proportion. Keep the preferred size and show fewer entries.
            const STRIP_GAP: f32 = 8.;
            const STRIP_PADDING: f32 = 20.;
            let available = (window.bounds().size.width.as_f32() - STRIP_PADDING).max(0.);
            let (tile_size, shown) =
                recent_strip_layout(available, self.empty_state.grouped.len(), thumb_size);
            let mut strip = div()
                .flex_none()
                .px(px(STRIP_PADDING / 2.))
                // The tint covers the old 12px page margin so the band reaches
                // the window bottom without moving its top edge. Padding is
                // symmetric (3 before + half of the 12) so the thumbnails stay
                // vertically centred and clear the rounded bottom corners.
                .py(px(9.))
                .bg(gpui_kit::rgba(if bright { 0x00000008 } else { 0xFFFFFF0A }));
            let mut row = div().id("empty-recents-row").flex().gap(px(STRIP_GAP));
            let open_paths = self.empty_state.open_paths.clone();
            for index in 0..shown {
                let open_paths = open_paths.clone();
                let mut tile = div()
                    .id(("empty-recent", index as u64))
                    .size(px(tile_size))
                    .flex_none()
                    // The tile must be a flex container: in block layout Taffy
                    // stretches an image to its intrinsic aspect ratio even when
                    // the height is set, so a portrait thumbnail grew past the
                    // square tile and its bottom corners were clipped flat.
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(TILE_RADIUS))
                    .cursor_pointer()
                    .bg(rgb(palette.control_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            this.open_path_from_dialog(open_paths[index].clone(), cx);
                        }),
                    );
                if let Some(image) = self
                    .empty_state
                    .thumbs
                    .get(self.empty_state.owner, &self.empty_state.keys[index])
                {
                    // Same as the sidebar: cover crops inside the img's own
                    // bounds and the corner radii apply to the visible sprite.
                    tile = tile.child(
                        img(image)
                            .size(px(tile_size))
                            .object_fit(ObjectFit::Cover)
                            .rounded(px(TILE_RADIUS)),
                    );
                }
                row = row.child(tile);
            }
            strip = strip.child(row);
            page = page.child(strip);
        }
        page.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_strip_keeps_tile_size_and_drops_whole_entries() {
        // 524px holds eight 52px tiles plus gaps; the rest are not shown.
        assert_eq!(recent_strip_layout(524., 10, 52.), (52., 8));
        // A short list keeps every entry.
        assert_eq!(recent_strip_layout(524., 3, 52.), (52., 3));
        // Narrow windows show fewer tiles, never smaller ones.
        assert_eq!(recent_strip_layout(280., 10, 52.), (52., 4));
        // Degenerate width still renders one whole tile.
        assert_eq!(recent_strip_layout(0., 5, 52.), (52., 1));
    }

    #[test]
    fn recents_group_by_folder_keeping_the_latest_per_folder() {
        let recents = vec![
            crate::settings::RecentFile::new("/a/2.png"),
            crate::settings::RecentFile::new("/b/1.png"),
            crate::settings::RecentFile::new("/a/1.png"),
        ];
        let grouped = grouped_recents(&recents);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0].path, "/a/2.png");
        assert_eq!(grouped[1].path, "/b/1.png");
    }

    #[test]
    fn preferences_slot_clears_a_floating_bar_only_when_one_is_drawn() {
        // Stacked bars (Windows/Linux) already pushed the page down.
        assert_eq!(settings_slot_inset(0.), 8.);
        // macOS floats its 28px bar over the full-bleed page.
        assert_eq!(settings_slot_inset(28.), 36.);
    }

    #[test]
    fn recents_grouping_caps_at_the_limit() {
        let recents: Vec<crate::settings::RecentFile> = (0..30)
            .map(|index| crate::settings::RecentFile::new(format!("/dir{index}/1.png")))
            .collect();
        assert_eq!(grouped_recents(&recents).len(), RECENT_LIMIT);
    }
}
