//! Culling review lifecycle, keyboard handling and decision changes.

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::{Context, Keystroke, ScrollStrategy, UniformListScrollHandle, Window};

use super::state::*;
use crate::culling::{CullCounts, CullDecision};
use crate::image_document::{ImageOrientation, ImageTransform};
use crate::main_window::{
    MainWindow, MissingTile, ThumbRequest, ThumbSurface, color_mode, release_images,
};
use crate::thumbnail_cache::ThumbKey;

impl MainWindow {
    /// Culling is available for a file-backed image whose folder listing is
    /// present, outside gallery/compare modes.
    pub(in crate::main_window) fn culling_available(&self) -> bool {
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

    pub(in crate::main_window) fn toggle_culling(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn deactivate_culling(&mut self, cx: &mut Context<Self>) {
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
    pub(in crate::main_window) fn abandon_culling(&mut self, cx: &mut Context<Self>) {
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
    pub(in crate::main_window) fn sync_culling(&mut self, window: &Window, cx: &mut Context<Self>) {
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
    ///
    /// Only read through `test_api`, which is compiled out of plain release
    /// builds; gate the method with the same condition to avoid a dead-code
    /// warning there.
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub(in crate::main_window) fn culling_list_counts(&self) -> [usize; 3] {
        [
            self.culling.lists[LIST_PENDING].paths.len(),
            self.culling.lists[LIST_KEEP].paths.len(),
            self.culling.lists[LIST_REJECT].paths.len(),
        ]
    }

    pub(in crate::main_window) fn culling_counts(&self) -> CullCounts {
        self.culling.session.counts_for(&self.culling_entries())
    }

    pub(super) fn culling_entries(&self) -> Vec<PathBuf> {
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
    pub(super) fn culling_current_path(&self) -> Option<PathBuf> {
        self.session
            .pending_path
            .clone()
            .or_else(|| self.session.file_path_owned())
    }

    pub(super) fn open_culling_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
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

    pub(super) fn cull_mark_current(&mut self, decision: CullDecision, cx: &mut Context<Self>) {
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

    pub(super) fn cull_clear_current(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn cull_undo(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn cull_step_in_list(&mut self, delta: isize, cx: &mut Context<Self>) {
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
}
