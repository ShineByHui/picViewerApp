//! Culling (selection review) mode.
//!
//! A session-only pass over the current folder: mark each image Keep or
//! Reject with single keys, jump to the next unmarked image, undo the last
//! change, and finally copy the kept images into a `Kept` subfolder of the
//! current directory from a summary overlay. Marks live in
//! `culling::CullingSession` (keyed by path), never touch the filesystem, and
//! are discarded when the mode ends.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::{
    AnyElement, AppContext, Context, FontWeight, Keystroke, MouseButton, MouseDownEvent, ObjectFit,
    Pixels, ScrollEvent, ScrollStrategy, SharedString, Size, UniformListScrollHandle, Window, div,
    img, px, rgb, rgba,
};

use super::sidebar::mix;
use super::{
    InteractiveElement, IntoElement, MainWindow, MissingTile, ParentElement, RenderSettings,
    StatefulInteractiveElement, Styled, StyledImage, ThumbBatch, ThumbRequest, ThumbSurface,
    color_mode, perceived_brightness, release_images,
};
use crate::culling::{CullCounts, CullDecision, CullingSession};
use crate::i18n::{t, tf};
use crate::image_document::{ColorSpaceMode, ImageOrientation, ImageTransform};
use crate::theme::lucide;
use crate::theme::overlay::{ACCENT, BAR_BG, SEPARATOR};
use crate::thumbnail_cache::{ThumbKey, ThumbOwner, ThumbnailCache};

/// Width of the right-hand culling lists dock; the image view gets the rest.
pub(super) const CULLING_DOCK_WIDTH: f32 = 304.;
const LIST_TILE: f32 = 40.;
const LIST_ROW_HEIGHT: f32 = 46.;
const LIST_CARD_HEIGHT: f32 = 42.;
const LIST_OVERSCAN: usize = 2;
const MAX_LIST_INFLIGHT: usize = 4;
const LIST_PENDING: usize = 0;
const LIST_KEEP: usize = 1;
const LIST_REJECT: usize = 2;

const KEEP_COLOR: u32 = 0x34C759;
const REJECT_COLOR: u32 = 0xFF453A;
const KEEP_TEXT: u32 = 0x7EE787;
const REJECT_TEXT: u32 = 0xFF8A80;
const PANEL_BG: u32 = 0x1C1C1EF7;
const PANEL_BORDER: u32 = 0xFFFFFF26;

#[derive(Clone, Copy)]
enum ButtonTone {
    Neutral,
    Keep,
    Reject,
}

struct CullingList {
    paths: Rc<Vec<PathBuf>>,
    scroll: UniformListScrollHandle,
}

impl Default for CullingList {
    fn default() -> Self {
        Self {
            paths: Rc::new(Vec::new()),
            scroll: UniformListScrollHandle::new(),
        }
    }
}

#[derive(Default)]
pub(super) struct CullingController {
    pub(super) active: bool,
    pub(super) summary_open: bool,
    session: CullingSession,
    /// Folder directory this session belongs to; leaving it ends the mode.
    dir: Option<PathBuf>,
    batch: Option<CullingBatch>,
    /// Thumbnail surface for the three lists (40 px tiles, shared cache).
    thumbs: ThumbnailCache,
    owner: ThumbOwner,
    pub(super) thumbs_batch: ThumbBatch,
    entries: Rc<Vec<PathBuf>>,
    cache_dir: Option<PathBuf>,
    cache_revision: u64,
    key_mode: Option<ColorSpaceMode>,
    key_device: u32,
    lists_revision: (u64, u64),
    lists: [CullingList; 3],
    visible_paths: HashSet<PathBuf>,
    current: Option<PathBuf>,
    /// Rotation/orientation the current image had when it entered review
    /// (taken from the viewer at enter, reset to upright when culling moves
    /// to another image or another file replaces it outside review). Preview
    /// rotations are undone back to this state on exit so they never leak
    /// into normal browsing.
    base_rotation: u16,
    base_orientation: ImageOrientation,
}

impl CullingController {
    pub(super) fn new(thumbs: ThumbnailCache, owner: ThumbOwner) -> Self {
        Self {
            thumbs,
            owner,
            ..Self::default()
        }
    }

    /// Forget the baseline of the image currently under review; the next
    /// image (opened in or outside review) starts upright as its own baseline.
    pub(super) fn reset_preview_baseline(&mut self) {
        self.base_rotation = 0;
        self.base_orientation = ImageOrientation::default();
    }
}

fn list_for_decision(decision: CullDecision) -> usize {
    match decision {
        CullDecision::Pending => LIST_PENDING,
        CullDecision::Keep => LIST_KEEP,
        CullDecision::Reject => LIST_REJECT,
    }
}

fn list_scroll_base(handle: &UniformListScrollHandle) -> gpui_kit::ScrollHandle {
    handle.0.borrow().base_handle.clone()
}

/// Visible row window of a list from its scroll handle, with overscan. Before
/// the first layout (bounds zero) feed the first few rows so tiles are ready.
fn visible_list_range(handle: &UniformListScrollHandle, len: usize) -> (usize, usize) {
    if len == 0 {
        return (0, 0);
    }
    let base = list_scroll_base(handle);
    let height = base.bounds().size.height.as_f32();
    let (top, bottom) = if height > 0.0 {
        let offset = (-base.offset().y.as_f32()).max(0.0);
        let top = (offset / LIST_ROW_HEIGHT).floor() as usize;
        let bottom = ((offset + height) / LIST_ROW_HEIGHT).ceil() as usize;
        (top, bottom)
    } else {
        (0, len.min(MAX_LIST_INFLIGHT * 2))
    };
    let top = top.saturating_sub(LIST_OVERSCAN).min(len);
    let bottom = (bottom + LIST_OVERSCAN).min(len);
    (top.min(bottom), bottom)
}

struct CullingBatch {
    total: usize,
    done: usize,
    failed: usize,
    dest: PathBuf,
    cancel: Arc<AtomicBool>,
}

enum BatchEvent {
    Progress {
        done: usize,
        failed: usize,
    },
    Finished {
        copied: usize,
        failed: usize,
        dest: PathBuf,
    },
}

fn plain_key(keystroke: &Keystroke) -> bool {
    !keystroke.modifiers.platform && !keystroke.modifiers.control && !keystroke.modifiers.alt
}

/// Single-file delete shortcuts are swallowed while culling: review never
/// changes files, and a stray Delete must not bypass that.
fn is_delete_key(keystroke: &Keystroke) -> bool {
    let key = keystroke.key.as_str();
    key == "delete"
        || ((keystroke.modifiers.platform || keystroke.modifiers.control) && key == "backspace")
}

/// First unused `Kept`, `Kept 2`, ... subfolder path under `parent`.
fn unique_kept_dir(parent: &Path) -> PathBuf {
    let mut candidate = parent.join("Kept");
    let mut suffix = 2usize;
    while candidate.exists() {
        candidate = parent.join(format!("Kept {suffix}"));
        suffix += 1;
    }
    candidate
}

fn button_colors(tone: ButtonTone, enabled: bool) -> (u32, u32, u32, u32) {
    if !enabled {
        return (0xFFFFFF12, 0xFFFFFF12, 0x8A8A8F, 0xFFFFFF1A);
    }
    match tone {
        ButtonTone::Neutral => (0xFFFFFF1A, 0xFFFFFF2E, 0xFFFFFF, 0xFFFFFF33),
        ButtonTone::Keep => (0x2E9E5B, 0x37B36A, 0xFFFFFF, 0x37B36A),
        ButtonTone::Reject => (0xB93A3E, 0xCF4348, 0xFFFFFF, 0xD14B50),
    }
}

fn overlay_button(
    cx: &mut Context<MainWindow>,
    id: &'static str,
    label: impl Into<SharedString>,
    tone: ButtonTone,
    enabled: bool,
    fill: bool,
    on_press: impl Fn(&mut MainWindow, &mut Context<MainWindow>) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    let (background, hover, text, border) = button_colors(tone, enabled);
    let mut button = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(32.))
        .px(px(14.))
        .rounded(px(10.))
        .border_1()
        .border_color(rgba(border))
        .bg(rgba(background))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(text))
        .child(label);
    if fill {
        button = button.w_full();
    }
    if enabled {
        button = button
            .cursor_pointer()
            .hover(move |style| style.bg(rgba(hover)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    on_press(this, cx);
                }),
            );
    } else {
        button = button.opacity(0.55);
    }
    button.into_any_element()
}

/// Round icon button for stepping to the previous/next image in the culling
/// bar, replacing the plain `←/→` text hint.
fn nav_button(
    cx: &mut Context<MainWindow>,
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    delta: isize,
) -> AnyElement {
    let tip: SharedString = t(label);
    let tooltip_label = tip.clone();
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(tip)
        .tooltip(move |_, cx| {
            cx.new(|_| crate::ui::title_bar::ControlTooltip {
                text: tooltip_label.clone(),
            })
            .into()
        })
        .flex()
        .items_center()
        .justify_center()
        .size(px(32.))
        .rounded_full()
        .bg(rgba(0xFFFFFF14))
        .hover(|style| style.bg(rgba(0xFFFFFF2B)))
        .cursor_pointer()
        .child(
            gpui_kit::svg()
                .data(icon.as_bytes())
                .size(px(18.))
                .text_color(rgb(0xFFFFFF)),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.cull_step_in_list(delta, cx);
            }),
        )
        .into_any_element()
}

fn hint(text: impl Into<SharedString>) -> AnyElement {
    let text: SharedString = text.into();
    div()
        .px(px(4.))
        .text_size(px(11.))
        .text_color(rgb(0xFFFFFF99))
        .child(text)
        .into_any_element()
}

fn modal_backdrop(panel: AnyElement, cx: &mut Context<MainWindow>) -> AnyElement {
    div()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .right(px(0.))
        .bottom(px(0.))
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x00000099))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
            }),
        )
        .on_scroll(cx.listener(|_, _: &ScrollEvent, _, cx| {
            cx.stop_propagation();
        }))
        .child(panel)
        .into_any_element()
}

impl MainWindow {
    /// Culling is available for a file-backed image whose folder listing is
    /// present, outside gallery/compare modes.
    pub(super) fn culling_available(&self) -> bool {
        !self.gallery.active
            && !self.compare.active
            && self.session.document.is_some()
            && self.session.file_path().is_some()
            && self
                .session
                .folder
                .as_ref()
                .is_some_and(|folder| !folder.is_empty())
    }

    pub(super) fn toggle_culling(&mut self, cx: &mut Context<Self>) {
        if self.culling.active {
            if self.culling.batch.is_some() {
                return;
            }
            if self.culling.summary_open {
                self.deactivate_culling(cx);
            } else {
                self.request_exit_culling(cx);
            }
        } else if self.culling_available() {
            self.enter_culling(cx);
        }
    }

    fn enter_culling(&mut self, cx: &mut Context<Self>) {
        if !self.culling_available() {
            return;
        }
        if self.gallery.active {
            self.close_gallery(cx);
        }
        if self.compare.active {
            self.close_compare(cx);
        }
        self.loupe.active = false;
        self.stop_slideshow(cx);
        self.context_menu = None;
        self.viewport.cancel_motion();
        // Remember the orientation this image had in the viewer so preview
        // rotations during review can be undone on exit.
        self.culling.base_rotation = self.session.rotation;
        self.culling.base_orientation = self.session.orientation;
        self.culling.active = true;
        self.culling.summary_open = false;
        self.culling.session.clear_all();
        self.culling.dir = self
            .session
            .folder
            .as_ref()
            .map(|folder| folder.dir.clone());
        self.reset_culling_list_cache(cx);
        self.publish_menu_state(cx);
        cx.notify();
    }

    /// Drop the three-list thumbnails, grouping and scroll state. Used when
    /// the session starts/ends or its folder changes.
    fn reset_culling_list_cache(&mut self, cx: &mut Context<Self>) {
        let images = self.culling.thumbs.clear_owner(self.culling.owner);
        if !images.is_empty() {
            release_images(images, cx);
        }
        self.culling.thumbs_batch.reset();
        self.culling.entries = Rc::new(Vec::new());
        self.culling.cache_dir = None;
        self.culling.cache_revision = 0;
        self.culling.key_mode = None;
        self.culling.key_device = 0;
        self.culling.lists_revision = (u64::MAX, u64::MAX);
        self.culling.visible_paths.clear();
        self.culling.current = None;
        for list in &mut self.culling.lists {
            list.paths = Rc::new(Vec::new());
            list.scroll = UniformListScrollHandle::new();
        }
    }

    /// Leave review; if anything is marked, show the summary instead so the
    /// marks are never discarded by a single accidental Escape.
    fn request_exit_culling(&mut self, cx: &mut Context<Self>) {
        if self.culling.batch.is_some() {
            return;
        }
        let counts = self.culling.session.counts_for(&self.culling_entries());
        if counts.marked() > 0 {
            self.culling.summary_open = true;
            cx.notify();
        } else {
            self.deactivate_culling(cx);
        }
    }

    fn deactivate_culling(&mut self, cx: &mut Context<Self>) {
        if self.clear_culling_state(cx) {
            // Preview rotations (↑/↓) never outlive the review session: put
            // the current image back the way it entered review.
            self.restore_culling_preview(cx);
            self.publish_menu_state(cx);
        }
        cx.notify();
    }

    /// Leave review because another source (a clipboard/download memory
    /// image) replaces the viewer outright: drop the review UI and any
    /// preview rotation/baseline without reloading the reviewed file.
    pub(super) fn abandon_culling(&mut self, cx: &mut Context<Self>) {
        if !self.culling.active {
            return;
        }
        self.clear_culling_state(cx);
        self.culling.reset_preview_baseline();
        self.session.rotation = 0;
        self.session.orientation = ImageOrientation::default();
        self.publish_menu_state(cx);
        cx.notify();
    }

    /// Clear the review UI/session state without touching the viewer's
    /// document or rotation baseline. Returns whether review was active.
    fn clear_culling_state(&mut self, cx: &mut Context<Self>) -> bool {
        let was_active = self.culling.active;
        self.culling.active = false;
        self.culling.summary_open = false;
        self.culling.session.clear_all();
        self.culling.dir = None;
        self.reset_culling_list_cache(cx);
        was_active
    }

    /// Undo review-time rotation previews on the current image.
    ///
    /// Restoring only the rotation counters is not enough: the document may
    /// already be rotated in memory (or a preview transform may still be in
    /// flight). Reload the current file under its pre-review orientation when
    /// a preview was applied.
    fn restore_culling_preview(&mut self, cx: &mut Context<Self>) {
        let (base_rotation, base_orientation) =
            (self.culling.base_rotation, self.culling.base_orientation);
        let current = self.session.file_path_owned();
        // Another file is already loading (opened outside review): its load
        // resets the preview rotation and must not be overwritten with this
        // image's baseline.
        let other_load_pending = self
            .session
            .pending_path
            .as_deref()
            .is_some_and(|pending| current.as_deref() != Some(pending));
        if other_load_pending {
            return;
        }
        let changed =
            self.session.rotation != base_rotation || self.session.orientation != base_orientation;
        let in_flight =
            self.session.transform_task.is_some() || !self.session.pending_transforms.is_empty();
        self.session.rotation = base_rotation;
        self.session.orientation = base_orientation;
        if !(changed || in_flight) {
            return;
        }
        // The folder is gone (deleted underneath the review): there is no
        // image to restore, the viewer is being cleared or rescanned.
        let folder_gone = self
            .session
            .folder
            .as_ref()
            .is_none_or(|folder| folder.is_empty());
        if folder_gone {
            return;
        }
        if let Some(path) = current {
            self.open_path(path, false, cx);
        }
    }

    /// End the session when the folder changes or empties underneath it, and
    /// otherwise keep the three-list grouping and its thumbnails in sync.
    pub(super) fn sync_culling(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.culling.active || self.culling.batch.is_some() {
            return;
        }
        let dir = self
            .session
            .folder
            .as_ref()
            .filter(|folder| !folder.is_empty())
            .map(|folder| folder.dir.clone());
        if dir.as_deref() != self.culling.dir.as_deref() {
            self.deactivate_culling(cx);
            return;
        }
        let Some(dir) = dir else {
            return;
        };
        let revision = self.session.folder_scan.revision;
        // Compare the folder shape through slices only; cloning the whole path
        // list every frame was measurable on large folders. The snapshot is
        // rebuilt only when the directory, scan revision or shape changed.
        let dir_changed = self.culling.cache_dir.as_deref() != Some(dir.as_path());
        let entries_changed = {
            let folder = self.session.folder.as_ref();
            let len = folder.map_or(0, |folder| folder.len());
            let first = folder.and_then(|folder| folder.entries().first().map(PathBuf::as_path));
            self.culling.entries.len() != len
                || self.culling.entries.first().map(PathBuf::as_path) != first
        };
        let identity_changed =
            dir_changed || self.culling.cache_revision != revision || entries_changed;
        if identity_changed {
            let entries: Vec<PathBuf> = self
                .session
                .folder
                .as_ref()
                .map(|folder| folder.entries().to_vec())
                .unwrap_or_default();
            if dir_changed {
                self.reset_culling_list_cache(cx);
            }
            self.culling.cache_dir = Some(dir);
            self.culling.cache_revision = revision;
            self.culling.entries = Rc::new(entries);
            self.culling.lists_revision = (u64::MAX, u64::MAX);
        }

        let mode = color_mode(cx);
        let device = (LIST_TILE * window.scale_factor()).round().max(1.0) as u32;
        if self.culling.key_mode != Some(mode) || self.culling.key_device != device {
            if self.culling.key_mode.is_some() {
                let images = self.culling.thumbs.clear_owner(self.culling.owner);
                if !images.is_empty() {
                    release_images(images, cx);
                }
            }
            self.culling.key_mode = Some(mode);
            self.culling.key_device = device;
            self.culling.lists_revision = (u64::MAX, u64::MAX);
        }

        let signature = (self.culling.cache_revision, self.culling.session.revision());
        if self.culling.lists_revision != signature {
            self.culling.lists_revision = signature;
            let mut pending = Vec::new();
            let mut keep = Vec::new();
            let mut reject = Vec::new();
            for path in self.culling.entries.iter() {
                match self.culling.session.decision(path) {
                    CullDecision::Pending => pending.push(path.clone()),
                    CullDecision::Keep => keep.push(path.clone()),
                    CullDecision::Reject => reject.push(path.clone()),
                }
            }
            self.culling.lists[LIST_PENDING].paths = Rc::new(pending);
            self.culling.lists[LIST_KEEP].paths = Rc::new(keep);
            self.culling.lists[LIST_REJECT].paths = Rc::new(reject);
            self.culling.current = None;
        }

        // Follow the image under review in whichever list it currently lives.
        let current = self.culling_current_path();
        if self.culling.current != current {
            self.culling.current = current.clone();
            if let Some(path) = current.as_deref() {
                let list = list_for_decision(self.culling.session.decision(path));
                if let Some(row) = self.culling.lists[list]
                    .paths
                    .iter()
                    .position(|entry| entry == path)
                {
                    self.culling.lists[list]
                        .scroll
                        .scroll_to_item(row, ScrollStrategy::Nearest);
                }
            }
        }

        // Feed 40 px thumbnails for the visible rows of all three lists. One
        // background stat batch per frame; decodes stay capped per owner.
        let mut needed: Vec<PathBuf> = Vec::new();
        let mut visible: HashSet<PathBuf> = HashSet::new();
        for idx in 0..3 {
            let len = self.culling.lists[idx].paths.len();
            if len == 0 {
                continue;
            }
            let (top, bottom) = visible_list_range(&self.culling.lists[idx].scroll, len);
            for row in top..bottom {
                let path = self.culling.lists[idx].paths[row].clone();
                visible.insert(path.clone());
                let key = ThumbKey::new(&path, mode, device, device);
                if !self
                    .culling
                    .thumbs
                    .trust_without_stat(self.culling.owner, &key)
                {
                    needed.push(path);
                }
            }
        }
        self.culling.visible_paths = visible;
        if !needed.is_empty()
            && self.culling.thumbs.pending_len(self.culling.owner) < MAX_LIST_INFLIGHT
        {
            let request = ThumbRequest::new(
                self.culling.owner,
                mode,
                crate::image_document::thumbnail_budget(device),
                device,
                MissingTile::Drop,
            );
            self.spawn_thumb_stats(
                ThumbSurface::Culling,
                needed,
                cx,
                move |this, cx, stats, _elapsed| {
                    if this.culling.key_mode != Some(request.mode) {
                        return;
                    }
                    for (path, modified) in stats {
                        if !this.culling.visible_paths.contains(&path) {
                            continue;
                        }
                        if this.culling.thumbs.pending_len(request.owner) >= MAX_LIST_INFLIGHT {
                            break;
                        }
                        let key =
                            ThumbKey::new(&path, request.mode, request.device, request.device);
                        let thumbs = this.culling.thumbs.clone();
                        this.pump_thumbnail_at(&thumbs, key, request, modified, cx);
                    }
                },
            );
        }
    }

    /// Row counts of the docked lists as `[pending, keep, reject]`.
    pub(super) fn culling_list_counts(&self) -> [usize; 3] {
        [
            self.culling.lists[LIST_PENDING].paths.len(),
            self.culling.lists[LIST_KEEP].paths.len(),
            self.culling.lists[LIST_REJECT].paths.len(),
        ]
    }

    pub(super) fn culling_counts(&self) -> CullCounts {
        self.culling.session.counts_for(&self.culling_entries())
    }

    fn culling_entries(&self) -> Vec<PathBuf> {
        self.session
            .folder
            .as_ref()
            .filter(|folder| !folder.is_empty())
            .map(|folder| folder.entries().to_vec())
            .unwrap_or_default()
    }

    /// Path whose image/mark is currently targeted. While the next image is
    /// decoding, navigation has already moved the cursor, so use that pending
    /// file instead of the one still painted for a moment.
    fn culling_current_path(&self) -> Option<PathBuf> {
        self.session
            .pending_path
            .clone()
            .or_else(|| self.session.file_path_owned())
    }

    fn open_culling_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self
            .session
            .folder
            .as_mut()
            .is_some_and(|folder| folder.select(&path))
        {
            self.stop_slideshow(cx);
            // Rotation in review is a per-image preview: leaving the image
            // drops it so the next view starts upright, and that upright
            // state becomes the next image's preview baseline.
            self.session.rotation = 0;
            self.session.orientation = ImageOrientation::default();
            self.culling.reset_preview_baseline();
            self.open_path(path, false, cx);
            cx.notify();
        }
    }

    fn cull_mark_current(&mut self, decision: CullDecision, cx: &mut Context<Self>) {
        if self.culling.summary_open || self.culling.batch.is_some() {
            return;
        }
        let Some(path) = self.culling_current_path() else {
            return;
        };
        self.culling.session.mark(&path, decision);
        let entries = self.culling_entries();
        let next = self
            .culling
            .session
            .next_pending(&entries, Some(&path))
            .and_then(|index| entries.get(index).cloned());
        match next {
            Some(next) if next != path => self.open_culling_path(next, cx),
            Some(_) => cx.notify(),
            None => {
                self.culling.summary_open = true;
                cx.notify();
            }
        }
    }

    fn cull_clear_current(&mut self, cx: &mut Context<Self>) {
        if self.culling.summary_open || self.culling.batch.is_some() {
            return;
        }
        let Some(path) = self.culling_current_path() else {
            return;
        };
        if self.culling.session.clear(&path) {
            cx.notify();
        }
    }

    fn cull_undo(&mut self, cx: &mut Context<Self>) {
        if self.culling.summary_open || self.culling.batch.is_some() {
            return;
        }
        let Some((path, _restored)) = self.culling.session.undo() else {
            return;
        };
        if self.culling_entries().iter().any(|entry| entry == &path) {
            self.open_culling_path(path, cx);
        } else {
            cx.notify();
        }
    }

    /// Left/right (and the dock's arrow buttons) walk the list the viewed
    /// image currently belongs to (Pending / Keep / Reject), in directory
    /// order. At the ends it wraps only when "Loop through folders" is on.
    fn cull_step_in_list(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.culling.summary_open || self.culling.batch.is_some() {
            return;
        }
        self.stop_slideshow(cx);
        let Some(current) = self.culling_current_path() else {
            return;
        };
        let list = list_for_decision(self.culling.session.decision(&current));
        let members: Vec<PathBuf> = self
            .culling_entries()
            .into_iter()
            .filter(|path| list_for_decision(self.culling.session.decision(path)) == list)
            .collect();
        let Some(pos) = members.iter().position(|path| path == &current) else {
            return;
        };
        let len = members.len();
        if len < 2 {
            return;
        }
        let loop_enabled = crate::app_state::state(cx).settings().loop_folders_enabled;
        let next = if delta < 0 {
            if pos == 0 {
                if !loop_enabled {
                    return;
                }
                len - 1
            } else {
                pos - 1
            }
        } else if pos + 1 >= len {
            if !loop_enabled {
                return;
            }
            0
        } else {
            pos + 1
        };
        self.open_culling_path(members[next].clone(), cx);
    }

    /// Copy every kept image into a new subfolder of the current directory.
    /// Originals are never moved or modified; rejects stay where they are.
    pub(super) fn start_culling_copy(&mut self, cx: &mut Context<Self>) {
        self.start_culling_copy_with(true, cx);
    }

    pub(super) fn start_culling_copy_with(&mut self, reveal: bool, cx: &mut Context<Self>) {
        if self.culling.batch.is_some() {
            return;
        }
        let paths = self.culling.session.kept(&self.culling_entries());
        if paths.is_empty() {
            return;
        }
        let dir = self.culling.dir.clone().or_else(|| {
            self.session
                .folder
                .as_ref()
                .map(|folder| folder.dir.clone())
        });
        let Some(dir) = dir else {
            return;
        };
        let dest = unique_kept_dir(&dir);
        let total = paths.len();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_job = cancel.clone();
        self.culling.batch = Some(CullingBatch {
            total,
            done: 0,
            failed: 0,
            dest: dest.clone(),
            cancel,
        });
        self.culling.summary_open = false;
        cx.notify();
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<BatchEvent>();
            let job = cx.background_executor().spawn(async move {
                if let Err(error) = std::fs::create_dir_all(&dest) {
                    crate::log_warn!("culling: could not create {}: {error}", dest.display());
                    let _ = tx.unbounded_send(BatchEvent::Finished {
                        copied: 0,
                        failed: paths.len(),
                        dest,
                    });
                    return;
                }
                // Show the destination before copying starts so the files can
                // be watched appearing in the system file manager.
                if reveal && let Err(error) = crate::platform::current().open_directory(&dest) {
                    crate::log_warn!(
                        "culling: could not open {} in the file manager: {error}",
                        dest.display()
                    );
                }
                let mut copied = 0usize;
                let mut failed = 0usize;
                for path in paths {
                    if cancel_job.load(Ordering::Relaxed) {
                        break;
                    }
                    let Some(name) = path.file_name() else {
                        failed += 1;
                        continue;
                    };
                    let target = dest.join(name);
                    if let Err(error) = std::fs::copy(&path, &target) {
                        failed += 1;
                        crate::log_warn!("culling: could not copy {}: {error}", path.display());
                    } else {
                        // Carry over what a byte copy does not: ACLs and
                        // extended attributes on Unix, then the source's
                        // access/modification/creation times. Only reads
                        // the source.
                        crate::exporter::copy_file_metadata(&path, &target);
                        match std::fs::metadata(&path) {
                            Ok(meta) => {
                                if let Ok(modified) = meta.modified()
                                    && let Err(error) = crate::platform::current().set_file_times(
                                        &target,
                                        meta.accessed().ok(),
                                        modified,
                                        meta.created().ok(),
                                    )
                                {
                                    crate::log_warn!(
                                        "culling: could not set times on {}: {error}",
                                        target.display()
                                    );
                                }
                            }
                            Err(error) => crate::log_warn!(
                                "culling: could not read metadata of {}: {error}",
                                path.display()
                            ),
                        }
                        copied += 1;
                    }
                    let _ = tx.unbounded_send(BatchEvent::Progress {
                        done: copied + failed,
                        failed,
                    });
                }
                let _ = tx.unbounded_send(BatchEvent::Finished {
                    copied,
                    failed,
                    dest,
                });
            });
            while let Some(event) = rx.next().await {
                let keep_going = this
                    .update(cx, |this, cx| match event {
                        BatchEvent::Progress { done, failed } => {
                            if let Some(batch) = this.culling.batch.as_mut() {
                                batch.done = done;
                                batch.failed = failed;
                            }
                            cx.notify();
                            true
                        }
                        BatchEvent::Finished {
                            copied,
                            failed,
                            dest,
                        } => {
                            this.finish_culling_copy(copied, failed, dest, cx);
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
            let _ = job.await;
        })
        .detach();
    }

    fn request_cancel_culling_batch(&mut self, cx: &mut Context<Self>) {
        if let Some(batch) = self.culling.batch.as_ref() {
            batch.cancel.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    fn finish_culling_copy(
        &mut self,
        copied: usize,
        failed: usize,
        dest: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let (total, cancel_requested) = self
            .culling
            .batch
            .as_ref()
            .map(|batch| (batch.total, batch.cancel.load(Ordering::Relaxed)))
            .unwrap_or((copied + failed, false));
        self.culling.batch = None;
        let folder = dest
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        // A cancel request that arrives after the last image was processed is
        // just a completed copy; only an early stop is reported as cancelled.
        let cancelled = cancel_requested && copied + failed < total;
        let message = if cancelled {
            Some(tf(
                "Copy cancelled: copied {} of {} images to {}",
                &[&copied.to_string(), &total.to_string(), &folder],
            ))
        } else if failed > 0 {
            Some(tf(
                "Copied {} images to {}, {} failed",
                &[&copied.to_string(), &folder, &failed.to_string()],
            ))
        } else if copied > 0 {
            Some(tf(
                "Copied {} images to {}",
                &[&copied.to_string(), &folder],
            ))
        } else {
            None
        };
        if let Some(message) = message {
            self.show_toast(message, cx);
        }
        cx.notify();
    }

    /// App-level interceptor for culling controls. Runs ahead of the viewer's
    /// action bindings so `S/K/X/U/Z`, arrows and Escape stay mode-local.
    pub(crate) fn handle_culling_key(
        &mut self,
        keystroke: &Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.context_menu.is_some() || self.chrome.menu_bar.is_some() {
            return false;
        }
        let key = keystroke.key.as_str();
        let plain = plain_key(keystroke);
        if !self.culling.active {
            if plain && key == "s" && self.culling_available() {
                self.enter_culling(cx);
                return true;
            }
            return false;
        }
        if is_delete_key(keystroke) {
            return true;
        }
        if self.culling.batch.is_some() {
            if plain && key == "escape" {
                self.request_cancel_culling_batch(cx);
                return true;
            }
            return plain;
        }
        if self.culling.summary_open {
            if plain && key == "escape" {
                self.culling.summary_open = false;
                cx.notify();
                return true;
            }
            if plain {
                let counts = self.culling_counts();
                match key {
                    // Primary action: save the kept images when there are any,
                    // otherwise close the summary and keep reviewing.
                    "enter" | "return" | "space" => {
                        if counts.keep > 0 {
                            self.start_culling_copy(cx);
                        } else {
                            self.culling.summary_open = false;
                            cx.notify();
                        }
                    }
                    "s" => {
                        if counts.keep > 0 {
                            self.start_culling_copy(cx);
                        }
                    }
                    "d" => self.deactivate_culling(cx),
                    "c" => {
                        self.culling.summary_open = false;
                        cx.notify();
                    }
                    _ => {}
                }
            }
            return plain;
        }
        if !plain {
            return false;
        }
        match key {
            "escape" => {
                self.request_exit_culling(cx);
                true
            }
            "k" | "enter" | "return" => {
                self.cull_mark_current(CullDecision::Keep, cx);
                true
            }
            "x" => {
                self.cull_mark_current(CullDecision::Reject, cx);
                true
            }
            "u" => {
                self.cull_clear_current(cx);
                true
            }
            "z" => {
                self.cull_undo(cx);
                true
            }
            "up" => {
                self.apply_transform(ImageTransform::Rotate90, cx);
                true
            }
            "down" => {
                self.apply_transform(ImageTransform::Rotate270, cx);
                true
            }
            "left" => {
                self.cull_step_in_list(-1, cx);
                true
            }
            "right" => {
                self.cull_step_in_list(1, cx);
                true
            }
            // Other modes and slideshow toggles stay off while reviewing.
            "g" | "c" | "l" | "s" | "p" => true,
            _ => false,
        }
    }

    pub(super) fn render_culling(
        &self,
        settings: &RenderSettings,
        palette: crate::theme::Palette,
        viewport_size: Size<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.culling.active {
            return None;
        }
        if let Some(batch) = self.culling.batch.as_ref() {
            return Some(self.render_culling_progress(batch, cx));
        }
        // Use the snapshot kept in sync with the folder by `sync_culling`
        // instead of re-cloning the folder listing every render.
        let entries = self.culling.entries.as_slice();
        if entries.is_empty() {
            return None;
        }
        let counts = self.culling.session.counts_for(entries);
        if self.culling.summary_open {
            return Some(self.render_culling_summary(counts, viewport_size, cx));
        }

        let current_path = self.culling_current_path();
        let decision = current_path
            .as_deref()
            .map(|path| self.culling.session.decision(path))
            .unwrap_or_default();
        let current_index = self
            .session
            .folder
            .as_ref()
            .map(|folder| folder.index() + 1)
            .unwrap_or(1);
        let total = entries.len().max(1);

        let status = div()
            .absolute()
            .top(px(10.))
            .left(px(0.))
            .right(px(0.))
            .flex()
            .justify_center()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(rgba(0x000000CC))
                    .text_size(px(12.))
                    .text_color(rgb(0xFFFFFF))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                        "{}  {}/{}",
                        t("Culling"),
                        current_index,
                        total
                    )))
                    .child(div().w(px(1.)).h(px(12.)).bg(rgba(0xFFFFFF33)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(div().text_color(rgb(KEEP_TEXT)).child(t("Keep")))
                            .child(counts.keep.to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(div().text_color(rgb(REJECT_TEXT)).child(t("Reject")))
                            .child(counts.reject.to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(div().text_color(rgb(0xFFFFFFB3)).child(t("Pending")))
                            .child(counts.pending.to_string()),
                    ),
            );

        let mut image_overlay = div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .right(px(CULLING_DOCK_WIDTH))
            .bottom(px(0.))
            .child(status);

        let badge = match decision {
            CullDecision::Keep => Some((t("Keep"), KEEP_COLOR)),
            CullDecision::Reject => Some((t("Reject"), REJECT_COLOR)),
            CullDecision::Pending => None,
        };
        if let Some((label, color)) = badge {
            image_overlay = image_overlay.child(
                div()
                    .absolute()
                    .top(px(12.))
                    .right(px(14.))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .bg(rgba((color << 8) | 0xF0))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xFFFFFF))
                    .child(label),
            );
        }

        let bar = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(16.))
            .bg(rgba(BAR_BG))
            .border_1()
            .border_color(rgba(0xFFFFFF1A))
            .shadow_lg()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                }),
            )
            .child(nav_button(
                cx,
                "cull-prev",
                lucide::CHEVRON_LEFT,
                "Previous File",
                -1,
            ))
            .child(nav_button(
                cx,
                "cull-next",
                lucide::CHEVRON_RIGHT,
                "Next File",
                1,
            ))
            .child(div().w(px(1.)).h(px(16.)).bg(rgba(SEPARATOR)))
            .child(overlay_button(
                cx,
                "cull-keep",
                format!("{}  K", t("Keep")),
                ButtonTone::Keep,
                true,
                false,
                |this, cx| this.cull_mark_current(CullDecision::Keep, cx),
            ))
            .child(overlay_button(
                cx,
                "cull-reject",
                format!("{}  X", t("Reject")),
                ButtonTone::Reject,
                true,
                false,
                |this, cx| this.cull_mark_current(CullDecision::Reject, cx),
            ))
            .child(overlay_button(
                cx,
                "cull-clear",
                format!("{}  U", t("Clear Mark")),
                ButtonTone::Neutral,
                true,
                false,
                |this, cx| this.cull_clear_current(cx),
            ))
            .child(overlay_button(
                cx,
                "cull-undo",
                format!("{}  Z", t("Undo")),
                ButtonTone::Neutral,
                true,
                false,
                |this, cx| this.cull_undo(cx),
            ))
            .child(div().w(px(1.)).h(px(16.)).bg(rgba(SEPARATOR)))
            .child(hint(format!("Esc {}", t("Exit"))));

        let bottom = div()
            .absolute()
            .bottom(px(14.))
            .left(px(0.))
            .right(px(0.))
            .flex()
            .justify_center()
            .child(bar);
        image_overlay = image_overlay.child(bottom);

        let dock = self.render_culling_dock(settings, palette, window, cx);

        Some(
            div()
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .right(px(0.))
                .bottom(px(0.))
                .child(image_overlay)
                .child(dock)
                .into_any_element(),
        )
    }

    /// Right-hand dock with the three decision lists (pending / keep /
    /// reject), each virtualised with small cover thumbnails.
    fn render_culling_dock(
        &self,
        settings: &RenderSettings,
        palette: crate::theme::Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bright = perceived_brightness(settings.background) > 0.5;
        let panel_bg = if bright {
            mix(settings.background, 0x000000, 0.08)
        } else {
            mix(settings.background, 0xFFFFFF, 0.04)
        };
        let text = if bright { 0x000000 } else { 0xFFFFFF };
        let secondary = if bright { 0x00000099 } else { 0xFFFFFF99 };
        let separator = if bright { 0x0000001F } else { 0xFFFFFF1F };
        let placeholder = if bright { 0x00000014 } else { 0xFFFFFF1F };
        let hover_bg = if bright { 0x0000000F } else { 0xFFFFFF0F };
        let accent = palette.accent;
        let keep_label = if bright { 0x1F7A3D } else { KEEP_TEXT };
        let reject_label = if bright { 0xC62828 } else { REJECT_TEXT };
        let current_path = self.culling_current_path();
        let mode = self.culling.key_mode.unwrap_or_else(|| color_mode(cx));
        let device = if self.culling.key_device == 0 {
            (LIST_TILE * window.scale_factor()).round().max(1.0) as u32
        } else {
            self.culling.key_device
        };
        let thumbs = self.culling.thumbs.clone();
        let owner = self.culling.owner;
        let weak = cx.entity().downgrade();
        let mut sections: Vec<AnyElement> = Vec::with_capacity(3);
        for idx in 0..3 {
            let (label, label_color, dot_color) = match idx {
                LIST_PENDING => (t("Pending"), secondary, secondary),
                LIST_KEEP => (t("Keep"), keep_label, KEEP_COLOR),
                _ => (t("Reject"), reject_label, REJECT_COLOR),
            };
            let paths = self.culling.lists[idx].paths.clone();
            let count = paths.len();
            let handle = self.culling.lists[idx].scroll.clone();
            let mut header = div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .h(px(34.))
                .px(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(div().size(px(7.)).rounded_full().bg(rgb(dot_color)))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(label_color))
                                .child(label),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(px(16.))
                                .min_w(px(18.))
                                .px(px(5.))
                                .rounded_full()
                                .bg(rgba((label_color << 8) | 0x24))
                                .text_size(px(10.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(label_color))
                                .child(count.to_string()),
                        ),
                );
            if idx == LIST_KEEP && count > 0 {
                let weak_save = weak.clone();
                header = header.child(
                    div()
                        .id("culling-save")
                        .flex()
                        .items_center()
                        .h(px(22.))
                        .px(px(9.))
                        .rounded_full()
                        .bg(rgba((keep_label << 8) | 0x1F))
                        .text_size(px(10.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(keep_label))
                        .cursor_pointer()
                        .hover(move |style| style.bg(rgba((keep_label << 8) | 0x3D)))
                        .child(t("Save"))
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_: &MouseDownEvent, _window, cx| {
                                cx.stop_propagation();
                                if let Some(entity) = weak_save.upgrade() {
                                    entity.update(cx, |this, cx| {
                                        this.start_culling_copy(cx);
                                    });
                                }
                            },
                        ),
                );
            }
            let mut section = div().flex().flex_col().flex_1().min_h(px(0.));
            if idx > 0 {
                section = section.border_t_1().border_color(rgba(separator));
            }
            section = section.child(header);
            if count == 0 {
                section = section.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h(px(0.))
                        .items_center()
                        .justify_center()
                        .text_size(px(11.))
                        .text_color(rgb(secondary))
                        .child("—"),
                );
            } else {
                let paths_for_list = paths.clone();
                let current_for_list = current_path.clone();
                let thumbs_for_list = thumbs.clone();
                let weak_for_list = weak.clone();
                let list = gpui_kit::uniform_list(
                    ("culling-list", idx as u64),
                    count,
                    move |range, _window, _cx| {
                        range
                            .map(|row| {
                                let path = paths_for_list[row].clone();
                                let is_current =
                                    current_for_list.as_deref() == Some(path.as_path());
                                let name = path
                                    .file_name()
                                    .map(|name| name.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                let key = ThumbKey::new(&path, mode, device, device);
                                let thumb = thumbs_for_list.get(owner, &key);
                                let weak_row = weak_for_list.clone();
                                let click_path = path.clone();
                                let mut card = div()
                                    .id(("culling-row", ((idx as u64) << 32) | row as u64))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .w_full()
                                    .h(px(LIST_CARD_HEIGHT))
                                    .px(px(5.))
                                    .rounded(px(10.))
                                    .cursor_pointer()
                                    .hover(move |style| style.bg(rgba(hover_bg)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        move |_: &MouseDownEvent, _window, cx| {
                                            cx.stop_propagation();
                                            if let Some(entity) = weak_row.upgrade() {
                                                entity.update(cx, |this, cx| {
                                                    this.open_culling_path(click_path.clone(), cx);
                                                });
                                            }
                                        },
                                    );
                                if is_current {
                                    card = card.bg(rgba((accent << 8) | 0x26)).child(
                                        div()
                                            .absolute()
                                            .left(px(0.))
                                            .top(px(9.))
                                            .bottom(px(9.))
                                            .w(px(3.))
                                            .rounded_full()
                                            .bg(rgb(accent)),
                                    );
                                }
                                let thumb_el: AnyElement = if let Some(image) = thumb {
                                    img(image)
                                        .flex_none()
                                        .size(px(LIST_TILE))
                                        .rounded(px(7.))
                                        .border_1()
                                        .border_color(rgba(separator))
                                        .object_fit(ObjectFit::Cover)
                                        .into_any_element()
                                } else {
                                    div()
                                        .flex_none()
                                        .size(px(LIST_TILE))
                                        .rounded(px(7.))
                                        .bg(rgba(placeholder))
                                        .into_any_element()
                                };
                                let tip_name = name.clone();
                                let name_el = div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .text_size(px(12.))
                                    .font_weight(if is_current {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(rgb(text))
                                    .child(name);
                                div()
                                    .w_full()
                                    .h(px(LIST_ROW_HEIGHT))
                                    .px(px(6.))
                                    .flex()
                                    .items_center()
                                    .child(
                                        card.tooltip(move |_, cx| {
                                            cx.new(|_| crate::ui::title_bar::ControlTooltip {
                                                text: tip_name.clone().into(),
                                            })
                                            .into()
                                        })
                                        .child(thumb_el)
                                        .child(name_el),
                                    )
                                    .into_any_element()
                            })
                            .collect::<Vec<AnyElement>>()
                    },
                )
                .track_scroll(&handle)
                .size_full();
                section = section.child(div().flex_1().min_h(px(0.)).child(list));
            }
            sections.push(section.into_any_element());
        }

        div()
            .id("culling-dock")
            .absolute()
            .top(px(0.))
            .right(px(0.))
            .bottom(px(0.))
            .w(px(CULLING_DOCK_WIDTH))
            .flex()
            .flex_col()
            .bg(rgb(crate::theme::display_color(window, panel_bg)))
            .border_l_1()
            .border_color(rgba(separator))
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
            .on_pinch(cx.listener(|_, _: &gpui_kit::PinchEvent, _, cx| {
                cx.stop_propagation();
            }))
            .children(sections)
            .into_any_element()
    }

    fn render_culling_summary(
        &self,
        counts: CullCounts,
        viewport_size: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stat = |value: usize, label: String, color: u32| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .flex_1()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(color))
                        .child(value.to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(0xFFFFFFA6))
                        .child(label),
                )
        };

        let mut panel = div()
            .w(px(420.))
            .max_w(px((viewport_size.width.as_f32() - 40.).max(260.)))
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(20.))
            .rounded(px(12.))
            .bg(rgba(PANEL_BG))
            .border_1()
            .border_color(rgba(PANEL_BORDER))
            .shadow_lg()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xFFFFFF))
                    .child(t("Culling Summary")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(stat(counts.keep, t("Keep").to_string(), KEEP_TEXT))
                    .child(stat(counts.reject, t("Reject").to_string(), REJECT_TEXT))
                    .child(stat(counts.pending, t("Pending").to_string(), 0xFFFFFFCC)),
            );

        panel = panel
            .child(overlay_button(
                cx,
                "cull-save",
                t("Save Kept Images").to_string(),
                ButtonTone::Keep,
                counts.keep > 0,
                true,
                |this, cx| this.start_culling_copy(cx),
            ))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(div().flex_1().child(overlay_button(
                        cx,
                        "cull-continue",
                        t("Continue").to_string(),
                        ButtonTone::Neutral,
                        true,
                        true,
                        |this, cx| {
                            this.culling.summary_open = false;
                            cx.notify();
                        },
                    )))
                    .child(div().flex_1().child(overlay_button(
                        cx,
                        "cull-discard",
                        t("Discard Marks and Exit").to_string(),
                        ButtonTone::Neutral,
                        true,
                        true,
                        |this, cx| this.deactivate_culling(cx),
                    ))),
            );

        modal_backdrop(panel.into_any_element(), cx)
    }

    fn render_culling_progress(&self, batch: &CullingBatch, cx: &mut Context<Self>) -> AnyElement {
        let done = batch.done.min(batch.total);
        let fraction = if batch.total == 0 {
            0.0
        } else {
            done as f32 / batch.total as f32
        };
        const TRACK_WIDTH: f32 = 324.;
        let fill_width = (TRACK_WIDTH * fraction).clamp(0., TRACK_WIDTH);
        let dest_name = batch
            .dest
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let panel = div()
            .w(px(360.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(18.))
            .rounded(px(12.))
            .bg(rgba(PANEL_BG))
            .border_1()
            .border_color(rgba(PANEL_BORDER))
            .shadow_lg()
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xFFFFFF))
                    .child(tf(
                        "Copying... {}/{}",
                        &[&done.to_string(), &batch.total.to_string()],
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .text_size(px(11.))
                    .text_color(rgb(0xFFFFFF99))
                    .child(t("Save to:"))
                    .child(dest_name),
            )
            .child(
                div()
                    .w_full()
                    .h(px(6.))
                    .rounded(px(3.))
                    .bg(rgba(0xFFFFFF26))
                    .child(
                        div()
                            .w(px(fill_width))
                            .h(px(6.))
                            .rounded(px(3.))
                            .bg(rgb(ACCENT)),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0xFFFFFF99))
                    .child(t(if batch.cancel.load(Ordering::Relaxed) {
                        "Cancelling..."
                    } else {
                        "Esc to cancel"
                    })),
            );
        modal_backdrop(panel.into_any_element(), cx)
    }
}
