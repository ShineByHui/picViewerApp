//! Picview-style guide page shown while no image is open: app icon, drop
//! hint, supported formats, open / default-viewer actions, a preferences
//! entry and a strip of recent-file thumbnails.

use super::sidebar::TILE_RADIUS;
use super::*;

const ICON_SIZE: f32 = 128.;
const THUMB_SIZE: f32 = 64.;
const RECENT_LIMIT: usize = 10;

/// Recent-file thumbnail cache for the empty state, keyed by path + mtime.
#[derive(Default)]
pub(super) struct EmptyStateController {
    thumbs: HashMap<PathBuf, (std::time::SystemTime, Arc<RenderImage>)>,
    pending: HashSet<PathBuf>,
    /// Recent files whose thumbnail failed to decode, keyed by the mtime at
    /// the failure. Not retried until the file changes or the recent list
    /// changes, so one corrupt file cannot trigger a decode every frame.
    failed: HashMap<PathBuf, std::time::SystemTime>,
    /// Recent paths seen on the previous sync; a change resets `failed`.
    last_paths: Vec<PathBuf>,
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

impl MainWindow {
    /// Decode thumbnails for the recent files shown on the guide page.
    pub(super) fn sync_empty_state(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.session.document.is_some() {
            return;
        }
        let recents = app_state::state(cx).prefs.recents.clone();
        let paths: Vec<PathBuf> = grouped_recents(&recents)
            .into_iter()
            .map(|recent| PathBuf::from(&recent.path))
            .collect();
        if paths.is_empty() {
            if !self.empty_state.thumbs.is_empty() {
                let images: Vec<Arc<RenderImage>> = self
                    .empty_state
                    .thumbs
                    .drain()
                    .map(|(_, (_, image))| image)
                    .collect();
                release_images(images, cx);
            }
            self.empty_state.failed.clear();
            self.empty_state.last_paths.clear();
            return;
        }
        if paths != self.empty_state.last_paths {
            self.empty_state.last_paths = paths.clone();
            self.empty_state.failed.clear();
        }
        let mode = color_mode(cx);
        let device = (THUMB_SIZE * window.scale_factor()).round().max(1.0) as u32;
        // Same rule as the sidebar strip: decode at tile size, not full size.
        let thumb_pixels = crate::image_document::thumbnail_budget(device);
        for path in paths {
            // The guide page lists at most ten local paths, so a per-frame
            // stat is cheap; the expensive part is the decode, which the
            // mtime checks below keep from repeating for cached files and
            // corrupt files alike.
            let Ok(modified) = std::fs::metadata(&path).and_then(|meta| meta.modified()) else {
                // Missing or unreadable: the recent list points at history,
                // so keep showing the cached tile (opening it reports the
                // error). The sidebar drops its tile instead, but it mirrors
                // a live directory listing.
                continue;
            };
            if self.empty_state.failed.get(&path) == Some(&modified) {
                // Failed to decode at this mtime: skip until the file changes.
                continue;
            }
            if self
                .empty_state
                .thumbs
                .get(&path)
                .is_some_and(|(mtime, _)| *mtime == modified)
            {
                continue;
            }
            if !self.empty_state.pending.insert(path.clone()) {
                continue;
            }
            let background_path = path.clone();
            let task = cx
                .background_executor()
                .spawn_with_priority(Priority::Low, async move {
                    let document =
                        ImageDocument::load_thumbnail(&background_path, mode, thumb_pixels).ok()?;
                    let frame = document.first_render()?;
                    // Cover-size at the source aspect; the tile centre-crops
                    // it, so non-square photos are never stretched.
                    let (iw, ih) = frame.size();
                    if iw == 0 || ih == 0 {
                        return None;
                    }
                    let scale = (device as f32 / iw as f32).max(device as f32 / ih as f32);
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
                    this.empty_state.pending.remove(&path);
                    if let Some(image) = result {
                        this.empty_state.failed.remove(&path);
                        if let Some((_, previous)) =
                            this.empty_state.thumbs.insert(path, (modified, image))
                        {
                            release_images(vec![previous], cx);
                        }
                        cx.notify();
                    } else {
                        // Remember the failure at this mtime so later frames
                        // skip the file until it changes.
                        this.empty_state.failed.insert(path, modified);
                    }
                });
            })
            .detach();
        }
    }

    /// The guide page filling the viewer while no image is open.
    pub(super) fn render_empty_state(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let palette = Palette::for_window(window);
        let recents = app_state::state(cx).prefs.recents.clone();
        // The page sits on the viewer background, which the user can set to
        // any colour; pick ink by its brightness like the viewer chrome does.
        let settings = app_state::state(cx).settings().clone();
        let bright = perceived_brightness(settings.background_rgb()) > 0.5;
        let ink = if bright { 0x000000 } else { 0xFFFFFF };
        let muted = if bright { 0x5A5A5F } else { 0xA8A8AD };
        let top_inset = crate::ui::title_bar::main_inset(window, settings.hide_titlebar)
            + menu_bar::inset(settings.menu_bar_enabled);

        let mut center = div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .px(px(24.));
        if let Some(icon) = app_icon(color_mode(cx)) {
            center = center.child(img(icon).size(px(ICON_SIZE)).object_fit(ObjectFit::Contain));
        }
        center = center
            .child(
                div()
                    .text_size(px(22.))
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

        let mut page = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .absolute()
                    .top(px(top_inset + 8.))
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
                    )),
            )
            .child(center);

        if !recents.is_empty() {
            // Reference: the clear pill sits on the plain page background
            // above the tinted thumbnail band, with a single-layer tint.
            page = page.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .px(px(10.))
                    .pb(px(6.))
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
            let mut strip = div()
                .flex_none()
                .px(px(10.))
                .py(px(6.))
                .bg(gpui_kit::rgba(if bright { 0x00000008 } else { 0xFFFFFF0A }));
            let mut row = div()
                .id("empty-recents-row")
                .flex()
                .gap(px(8.))
                .overflow_x_scroll();
            for (index, recent) in grouped_recents(&recents).iter().enumerate() {
                let path = PathBuf::from(&recent.path);
                let open_path = path.clone();
                let mut tile = div()
                    .id(("empty-recent", index as u64))
                    .size(px(THUMB_SIZE))
                    .flex_none()
                    .rounded(px(TILE_RADIUS))
                    .cursor_pointer()
                    .bg(rgb(palette.control_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            this.open_path_from_dialog(open_path.clone(), cx);
                        }),
                    );
                if let Some((_, image)) = self.empty_state.thumbs.get(&path) {
                    // Same as the sidebar: cover crops inside the img's own
                    // bounds and the corner radii apply to the visible sprite.
                    tile = tile.child(
                        img(image.clone())
                            .size(px(THUMB_SIZE))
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
    fn recents_grouping_caps_at_the_limit() {
        let recents: Vec<crate::settings::RecentFile> = (0..30)
            .map(|index| crate::settings::RecentFile::new(format!("/dir{index}/1.png")))
            .collect();
        assert_eq!(grouped_recents(&recents).len(), RECENT_LIMIT);
    }
}
