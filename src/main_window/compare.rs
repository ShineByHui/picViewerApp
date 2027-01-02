//! Split-screen comparison of two images with synchronised framing.
//!
//! Compare mode fills the viewer with two side-by-side panes: the current
//! image (A) on the left and a reference from the folder (B) on the right —
//! the next entry, or the previous one when A is last. Both panes show the
//! *whole* image and share one view transform the way View → Sync View does
//! across windows: the zoom is relative to each pane's fit scale (so equal-size
//! files line up pixel for pixel) and the pan is the same fraction of the
//! displayed image, clamped to each pane's own bounds. Pan and zoom in either
//! pane and both images look at the same place.
//!
//! The reference is decoded in the background with `load_thumbnail` under a
//! pixel budget derived from the pane size, so a second full-resolution
//! document never enters memory. Its texture is released when compare closes
//! or the pair changes.

use super::culling::CULLING_DOCK_WIDTH;
use super::sidebar::SIDEBAR_WIDTH;
use super::{
    InteractiveElement, IntoElement, MainWindow, ParentElement, RenderSettings, Styled,
    StyledImage, color_mode, release_images, viewer_size,
};
use crate::app_state;
use crate::folder::Folder;
use crate::frame_bridge::gpu;
use crate::image_document::{ColorSpaceMode, ImageDocument};
use crate::settings::Settings;
use crate::theme::Palette;
use crate::viewport::{self, ViewState};
use gpui_kit::{
    AnyElement, Context, Keystroke, MouseButton, MouseDownEvent, ObjectFit, Pixels, RenderImage,
    Size, Window, div, img, px, rgb,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Width of the gutter between the two panes.
const PANE_GAP: f32 = 2.0;

/// Dimensions of one comparison pane for a viewport area.
pub(super) fn pane_dims(width: f32, height: f32) -> (f32, f32) {
    (((width - PANE_GAP).max(2.0)) / 2.0, height)
}

/// Pointer x mapped into the shared pane-local coordinate system. Both panes
/// use the same local origin, so zooming with the cursor anchored in either
/// pane keeps that point under the pointer in both. `sidebar_inset` is the
/// portion of the window taken by the thumbnail sidebar on the left.
pub(super) fn compare_pointer_x(
    active: bool,
    sidebar_inset: f32,
    full_width: f32,
    pointer_x: f32,
) -> f32 {
    if !active {
        return pointer_x;
    }
    let available = (full_width - sidebar_inset).max(2.0);
    let local = (pointer_x - sidebar_inset).clamp(0.0, available);
    let (pane_width, _) = pane_dims(available, 0.0);
    if local <= pane_width {
        local
    } else if local >= pane_width + PANE_GAP {
        (local - pane_width - PANE_GAP).clamp(0.0, pane_width)
    } else {
        pane_width
    }
}

/// Which pane a sidebar click (or the arrow keys) retargets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ComparePane {
    Left,
    #[default]
    Right,
}

struct CompareReference {
    /// Original oriented source dimensions (layout geometry), not the decoded
    /// texture size — a budget-scaled decode must still map to the same scale
    /// as the primary image.
    width: u32,
    height: u32,
    image: Arc<RenderImage>,
}

#[derive(Default)]
pub(super) struct CompareController {
    pub(super) active: bool,
    /// Which pane the sidebar assigns to; changed by clicking a pane.
    pub(super) target: ComparePane,
    /// Explicitly chosen reference path. `None` follows the adjacent entry;
    /// picking from the sidebar or the arrow keys freezes it here.
    chosen: Option<PathBuf>,
    /// Resolved reference entry index for the current folder snapshot; drives
    /// the sidebar highlight and auto-scroll while comparing.
    reference_index: Option<usize>,
    reference: Option<CompareReference>,
    reference_name: String,
    /// (reference path, color mode) of the in-flight/last request.
    requested: Option<(PathBuf, ColorSpaceMode)>,
    /// Bumped on every request, cancel and close; a late decode that no longer
    /// matches releases its texture instead of installing it.
    reference_token: u64,
}

impl MainWindow {
    /// Whether the current folder offers a second image to compare against.
    pub(super) fn compare_available(&self) -> bool {
        self.session
            .folder
            .as_ref()
            .is_some_and(|folder| folder.len() >= 2)
    }

    /// Target pane for the next sidebar click or arrow-key reference change.
    pub(super) fn set_compare_target(&mut self, target: ComparePane, cx: &mut Context<Self>) {
        if self.compare.active && self.compare.target != target {
            self.compare.target = target;
            cx.notify();
        }
    }

    /// Move the reference (B) to the previous/next entry, skipping A, wrapping
    /// around the folder. Used by Up/Down while comparing.
    pub(super) fn step_compare_reference(&mut self, delta: i32, cx: &mut Context<Self>) {
        let snapshot = self.session.folder.as_ref().and_then(|folder| {
            let len = folder.len();
            if len < 2 {
                return None;
            }
            let current = folder.index().min(len - 1);
            let start = self.compare.reference_index.unwrap_or(current).min(len - 1) as isize;
            let mut index = start;
            for _ in 0..len {
                index = (index + delta as isize).rem_euclid(len as isize);
                if index as usize != current {
                    let path = folder.entries().get(index as usize)?.clone();
                    return Some((index as usize, path));
                }
            }
            None
        });
        let Some((index, path)) = snapshot else {
            return;
        };
        if self.compare.reference_index == Some(index) && self.compare.chosen.is_some() {
            return;
        }
        self.compare.reference_index = Some(index);
        self.compare.chosen = Some(path);
        cx.notify();
    }

    /// A sidebar tile click while comparing fills the active pane: the right
    /// pane sets reference B; the left pane navigates A to that entry. Picking
    /// the other pane's image swaps the two.
    pub(super) fn assign_compare_sidebar(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.compare.active {
            return;
        }
        let snapshot = self.session.folder.as_ref().and_then(|folder| {
            let len = folder.len();
            if index >= len {
                return None;
            }
            let current = folder.index().min(len - 1);
            let current_path = folder.entries().get(current)?.clone();
            let picked_path = folder.entries().get(index)?.clone();
            let reference_index = self.compare.reference_index;
            let reference_path = reference_index.and_then(|i| folder.entries().get(i).cloned());
            Some((
                current,
                current_path,
                picked_path,
                reference_index,
                reference_path,
            ))
        });
        let Some((current, current_path, picked_path, reference_index, reference_path)) = snapshot
        else {
            return;
        };
        match self.compare.target {
            ComparePane::Right => {
                if index == current {
                    // Choosing A's file for B swaps the two panes.
                    let Some(old_reference) = reference_path else {
                        return;
                    };
                    self.compare.chosen = Some(current_path);
                    self.navigate_compare_primary(old_reference, cx);
                } else {
                    self.compare.chosen = Some(picked_path);
                }
            }
            ComparePane::Left => {
                if index == current {
                    return;
                }
                if reference_index == Some(index) {
                    // Choosing B's file for A swaps the two panes.
                    self.compare.chosen = Some(current_path);
                } else if self.compare.chosen.is_none()
                    && let Some(reference) = reference_path
                {
                    // Freeze B where it is so changing A does not silently
                    // change the reference too.
                    self.compare.chosen = Some(reference);
                }
                self.navigate_compare_primary(picked_path, cx);
            }
        }
        cx.notify();
    }

    fn navigate_compare_primary(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(folder) = self.session.folder.as_mut() {
            folder.select(&path);
        }
        self.stop_slideshow(cx);
        self.open_path(path, false, cx);
        cx.notify();
    }

    /// Left strip reserved by the thumbnail sidebar while comparing. The
    /// sidebar is forced visible during compare so it can pick either pane's
    /// image; outside compare this returns 0 and panels follow the setting.
    pub(super) fn compare_sidebar_inset(&self) -> f32 {
        if self.compare.active && self.sidebar.visible(true) {
            SIDEBAR_WIDTH
        } else {
            0.0
        }
    }

    /// Viewer area for view math (fit, pan clamps, zoom anchors): one pane
    /// while comparing (minus the sidebar strip), the whole viewer otherwise.
    /// Shared with the input handlers so both operate in pane-local
    /// coordinates.
    pub(super) fn view_area_for(
        &self,
        menu_bar_enabled: bool,
        hide_titlebar: bool,
        window: &Window,
    ) -> Size<Pixels> {
        let area = viewer_size(menu_bar_enabled, hide_titlebar, window);
        if self.compare.active {
            return self.view_area_from_full(area.width.as_f32(), area.height.as_f32());
        }
        if self.culling.active {
            let width = (area.width.as_f32() - CULLING_DOCK_WIDTH).max(2.0);
            return gpui_kit::size(px(width), area.height);
        }
        area
    }

    pub(super) fn view_area_size(&self, settings: &Settings, window: &Window) -> Size<Pixels> {
        self.view_area_for(settings.menu_bar_enabled, settings.hide_titlebar, window)
    }

    /// Pane area derived from a full viewport size (used by the inertia
    /// driver, which only has the cached viewport dimensions).
    pub(super) fn view_area_from_full(&self, width: f32, height: f32) -> Size<Pixels> {
        if self.compare.active {
            let available = (width - self.compare_sidebar_inset()).max(2.0);
            let (pane_width, pane_height) = pane_dims(available, height);
            return gpui_kit::size(px(pane_width), px(pane_height));
        }
        if self.culling.active {
            // The right-hand decision lists take their own strip; the image
            // fits, clamps and zooms inside what remains.
            return gpui_kit::size(px((width - CULLING_DOCK_WIDTH).max(2.0)), px(height));
        }
        gpui_kit::size(px(width), px(height))
    }

    /// Entry index the sidebar highlights and scrolls to: B while the right
    /// pane is targeted, the current image while the left pane is targeted.
    pub(super) fn sidebar_focus_index(&self, folder: &Folder) -> usize {
        if self.compare.active
            && self.compare.target == ComparePane::Right
            && let Some(index) = self.compare.reference_index
            && index < folder.len()
        {
            return index;
        }
        folder.index()
    }

    /// Enter or leave split-screen comparison.
    pub(super) fn toggle_compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.compare.active {
            self.close_compare(cx);
            return;
        }
        // Culling is its own modal review; the panes cannot open over it.
        if self.culling.active {
            return;
        }
        if !self.compare_available() {
            return;
        }
        if self.gallery.active {
            self.close_gallery(cx);
        }
        self.stop_slideshow(cx);
        self.context_menu = None;
        self.viewport.cancel_motion();
        // A pane is about half as wide as the viewer; start from a fit for
        // that pane so both images are fully visible when comparison opens.
        self.compare.active = true;
        self.compare.target = ComparePane::Right;
        let settings = app_state::state(cx).settings().clone();
        let area = self.view_area_for(settings.menu_bar_enabled, settings.hide_titlebar, window);
        if let Some(document) = self.session.document.as_ref() {
            let fit = viewport::fit_scale(
                area.width.as_f32(),
                area.height.as_f32(),
                document.meta.width as f32,
                document.meta.height as f32,
                settings.crop_mode,
                settings.past_actual_size_enabled,
                window.scale_factor(),
            );
            self.viewport.view.reset_fit(fit);
        }
        self.publish_menu_state(cx);
        cx.notify();
    }

    /// Leave compare mode, dropping the reference texture.
    pub(super) fn close_compare(&mut self, cx: &mut Context<Self>) {
        if !self.compare.active {
            return;
        }
        self.deactivate_compare(cx);
    }

    fn deactivate_compare(&mut self, cx: &mut Context<Self>) {
        self.compare.active = false;
        self.compare.target = ComparePane::Right;
        self.compare.reference_index = None;
        self.compare.requested = None;
        self.compare.reference_token = self.compare.reference_token.wrapping_add(1);
        if let Some(old) = self.compare.reference.take() {
            release_images(vec![old.image], cx);
        }
        // Leave the viewer in its fitted single-image framing; `auto_fit` makes
        // the next sync recompute the full-viewport fit scale.
        self.viewport.view.auto_fit = true;
        self.viewport.view.pan_x = 0.0;
        self.viewport.view.pan_y = 0.0;
        self.publish_menu_state(cx);
        cx.notify();
    }

    /// App-level keystroke interceptor for compare controls. Runs ahead of the
    /// global action bindings so `c` and Escape win while comparing, without
    /// shadowing typed text elsewhere.
    pub(crate) fn handle_compare_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.gallery.active || self.context_menu.is_some() || self.chrome.menu_bar.is_some() {
            return false;
        }
        if keystroke.modifiers.modified() {
            return false;
        }
        match keystroke.key.as_str() {
            "c" => {
                if self.compare.active || self.compare_available() {
                    self.toggle_compare(window, cx);
                    return true;
                }
                false
            }
            "escape" if self.compare.active => {
                self.close_compare(cx);
                true
            }
            "up" if self.compare.active => {
                self.step_compare_reference(-1, cx);
                true
            }
            "down" if self.compare.active => {
                self.step_compare_reference(1, cx);
                true
            }
            _ => false,
        }
    }

    /// Keep the reference image in sync with the current folder entry and
    /// working color space. Called once per frame from `sync_window_state`.
    pub(super) fn sync_compare(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.compare.active {
            return;
        }
        // Resolve the pair without cloning a path per frame, and drop the
        // session borrow before any early-exit path touches `&mut self`.
        let mode = color_mode(cx);
        // Resolve the reference in a scoped borrow: an explicit choice wins
        // while it still exists in the folder, otherwise fall back to the
        // adjacent entry. The lookup reuses the previous index when it still
        // points at the chosen path, so a steady frame does no directory scan.
        let resolution = self.session.folder.as_ref().and_then(|folder| {
            let len = folder.len();
            if len < 2 {
                return None;
            }
            let current = folder.index().min(len - 1);
            let mut chosen_missing = false;
            let chosen_index = match &self.compare.chosen {
                Some(chosen) => {
                    let cached = self.compare.reference_index.filter(|&index| {
                        folder
                            .entries()
                            .get(index)
                            .is_some_and(|path| path.as_path() == chosen.as_path())
                    });
                    match cached.or_else(|| {
                        folder
                            .entries()
                            .iter()
                            .position(|path| path.as_path() == chosen.as_path())
                    }) {
                        Some(index) => Some(index),
                        None => {
                            chosen_missing = true;
                            None
                        }
                    }
                }
                None => None,
            };
            let reference_index = chosen_index.unwrap_or_else(|| {
                if current + 1 < len {
                    current + 1
                } else {
                    current - 1
                }
            });
            let path = folder.entries().get(reference_index)?;
            let unchanged = matches!(
                self.compare.requested.as_ref(),
                Some((requested_path, requested_mode))
                    if *requested_mode == mode && requested_path.as_path() == path.as_path()
            );
            Some((
                chosen_missing,
                reference_index,
                path.to_path_buf(),
                unchanged,
            ))
        });
        let Some((chosen_missing, reference_index, reference_path, unchanged)) = resolution else {
            self.deactivate_compare(cx);
            return;
        };
        if chosen_missing {
            // The chosen reference vanished (deleted/renamed/folder changed):
            // fall back to the adjacent entry.
            self.compare.chosen = None;
        }
        self.compare.reference_index = Some(reference_index);
        if unchanged {
            return;
        }
        self.compare.requested = Some((reference_path.clone(), mode));
        self.compare.reference_name = reference_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.compare.reference_token = self.compare.reference_token.wrapping_add(1);
        let token = self.compare.reference_token;
        if let Some(old) = self.compare.reference.take() {
            release_images(vec![old.image], cx);
        }
        let budget = self.compare_budget(window);
        let task = cx
            .background_executor()
            .spawn(async move { decode_compare_reference(&reference_path, mode, budget) });
        cx.spawn(async move |this, cx| {
            let decoded = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.compare.reference_token != token || !this.compare.active {
                    // A newer pair or a close superseded this decode.
                    if let Some(reference) = decoded {
                        release_images(vec![reference.image], cx);
                    }
                    return;
                }
                match decoded {
                    Some(reference) => {
                        this.compare.reference = Some(reference);
                        cx.notify();
                    }
                    None => {
                        this.compare.active = false;
                        this.compare.requested = None;
                        this.publish_menu_state(cx);
                        this.show_toast(crate::i18n::t("Unable to open image"), cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Pixel budget for the reference decode: about twice the viewport in
    /// physical pixels (enough for 1:1 display and some zoom), clamped so a
    /// huge screen cannot ask for a second full-resolution image.
    fn compare_budget(&self, window: &Window) -> u64 {
        let (width, height) = self.chrome.last_viewport_size.unwrap_or((1280.0, 800.0));
        let dpr = window.scale_factor().max(0.1) as f64;
        let physical = (width as f64 * dpr).max(1.0) * (height as f64 * dpr).max(1.0);
        (physical * 2.0).clamp(2_000_000.0, 16_000_000.0) as u64
    }

    /// Build the two-pane comparison scene in place of the normal single-image
    /// box. Both panes share the viewer's zoom/pan state in pane-local
    /// coordinates, so wheel zoom, drag pan and the zoom commands move both
    /// images together and keep the same relative framing.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_compare(
        &self,
        settings: &RenderSettings,
        viewport_size: Size<Pixels>,
        displayed: &ViewState,
        primary: (f32, f32),
        primary_texture: &Arc<RenderImage>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.compare.active {
            return None;
        }
        let vw = viewport_size.width.as_f32();
        let vh = viewport_size.height.as_f32();
        // While comparing the sidebar strip stays visible on the left so it
        // can fill either pane; the two panes split the remaining width.
        let sidebar_inset = self.compare_sidebar_inset();
        let available_w = (vw - sidebar_inset).max(2.0);
        let (pane_w, pane_h) = pane_dims(available_w, vh);
        if pane_w <= 0.0 || pane_h <= 0.0 {
            return None;
        }
        let ratio = window.scale_factor();

        // Primary pane: the viewer's own view, clamped to the pane instead of
        // the whole viewport.
        let mut primary_view = *displayed;
        primary_view.clamp_pan(pane_w, pane_h, primary.0, primary.1);
        let primary_fit = viewport::fit_scale(
            pane_w,
            pane_h,
            primary.0,
            primary.1,
            settings.crop_mode,
            settings.past_actual_size_enabled,
            ratio,
        )
        .max(0.0001);
        let primary_display_w = (primary.0 * primary_view.scale).max(0.0001);
        let primary_display_h = (primary.1 * primary_view.scale).max(0.0001);
        let pan_u = primary_view.pan_x / primary_display_w;
        let pan_v = primary_view.pan_y / primary_display_h;

        // Reference pane: the same zoom relative to its own fit scale and the
        // same pan fraction of the displayed image, then clamped to its own
        // bounds. Equal-size images line up exactly; differently sized ones
        // keep the same relative framing (View → Sync View semantics).
        let reference = self.compare.reference.as_ref();
        let mut reference_view = None;
        if let Some(reference) = reference {
            let ref_w = reference.width as f32;
            let ref_h = reference.height as f32;
            let ref_fit = viewport::fit_scale(
                pane_w,
                pane_h,
                ref_w,
                ref_h,
                settings.crop_mode,
                settings.past_actual_size_enabled,
                ratio,
            );
            let zoom = primary_view.scale / primary_fit;
            let ref_scale = ref_fit * zoom;
            let mut view = ViewState {
                scale: ref_scale,
                pan_x: pan_u * ref_w * ref_scale,
                pan_y: pan_v * ref_h * ref_scale,
                auto_fit: false,
            };
            view.clamp_pan(pane_w, pane_h, ref_w, ref_h);
            reference_view = Some(view);
        }

        let (pw, ph) = primary_view.display_size(primary.0, primary.1);
        let (pox, poy) = primary_view.origin(pane_w, pane_h, pw, ph);
        let name_a = self
            .session
            .file_path()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();

        let palette = Palette::for_window(window);
        let accent = palette.accent;
        let target = self.compare.target;
        let label = |text: String, active: bool| {
            div()
                .absolute()
                .left(px(10.))
                .top(px(10.))
                .px(px(10.))
                .py(px(4.))
                .rounded(px(6.))
                .bg(if active {
                    gpui_kit::rgba((accent << 8) | 0xF0)
                } else {
                    gpui_kit::rgba(0x000000B3)
                })
                .text_size(px(11.))
                .text_color(rgb(0xFFFFFF))
                .child(text)
        };
        let target_outline = |width: f32, height: f32| {
            div()
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .w(px(width))
                .h(px(height))
                .border(px(2.))
                .border_color(gpui_kit::rgba((accent << 8) | 0xB0))
        };

        // Clicking a pane targets it for sidebar selection; the event still
        // bubbles to the root so dragging the pane keeps panning both images.
        let mut pane_a = div()
            .id("compare-pane-a")
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .w(px(pane_w))
            .h(px(pane_h))
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                    this.set_compare_target(ComparePane::Left, cx);
                }),
            )
            .child(
                div()
                    .absolute()
                    .left(px(pox))
                    .top(px(poy))
                    .w(px(pw.max(1.0)))
                    .h(px(ph.max(1.0)))
                    .child(
                        img(primary_texture.clone())
                            .size_full()
                            .object_fit(ObjectFit::Fill),
                    ),
            );
        if target == ComparePane::Left {
            pane_a = pane_a.child(target_outline(pane_w, pane_h));
        }
        pane_a = pane_a.child(label(format!("A  {name_a}"), target == ComparePane::Left));

        let mut pane_b = div()
            .id("compare-pane-b")
            .absolute()
            .left(px(pane_w + PANE_GAP))
            .top(px(0.))
            .w(px(pane_w))
            .h(px(pane_h))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                    this.set_compare_target(ComparePane::Right, cx);
                }),
            );
        if let (Some(reference), Some(ref_view)) = (reference, reference_view) {
            let (rw, rh) = ref_view.display_size(reference.width as f32, reference.height as f32);
            let (rox, roy) = ref_view.origin(pane_w, pane_h, rw, rh);
            pane_b = pane_b.child(
                div()
                    .absolute()
                    .left(px(rox))
                    .top(px(roy))
                    .w(px(rw.max(1.0)))
                    .h(px(rh.max(1.0)))
                    .child(
                        img(reference.image.clone())
                            .size_full()
                            .object_fit(ObjectFit::Fill),
                    ),
            );
        } else {
            pane_b = pane_b.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(0x9A9A9F))
                    .child(crate::i18n::t("Loading…")),
            );
        }
        if target == ComparePane::Right {
            pane_b = pane_b.child(target_outline(pane_w, pane_h));
        }
        pane_b = pane_b.child(label(
            format!("B  {}", self.compare.reference_name),
            target == ComparePane::Right,
        ));

        let divider = div()
            .absolute()
            .left(px(pane_w))
            .top(px(0.))
            .w(px(PANE_GAP))
            .h(px(vh))
            .bg(gpui_kit::rgba(0xFFFFFF33));

        Some(
            div()
                .absolute()
                .top(px(0.))
                .left(px(sidebar_inset))
                .w(px(available_w))
                .h(px(vh))
                .overflow_hidden()
                .child(pane_a)
                .child(pane_b)
                .child(divider)
                .into_any_element(),
        )
    }
}

/// Decode the reference image to a still frame within `budget` pixels.
fn decode_compare_reference(
    path: &Path,
    mode: ColorSpaceMode,
    budget: u64,
) -> Option<CompareReference> {
    let document = ImageDocument::load_thumbnail(path, mode, budget).ok()?;
    let frame = document.first_render()?;
    Some(CompareReference {
        width: document.meta.width,
        height: document.meta.height,
        image: gpu(&frame),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_dims_split_the_area_minus_gutter() {
        assert_eq!(pane_dims(1002.0, 600.0), (500.0, 600.0));
        // Degenerate widths still leave a positive pane.
        assert_eq!(pane_dims(1.0, 10.0), (1.0, 10.0));
    }

    #[test]
    fn pointer_maps_into_pane_local_coordinates() {
        // Full width 1002, no sidebar -> two 500 px panes, gutter at 500..502.
        assert_eq!(compare_pointer_x(true, 0.0, 1002.0, 100.0), 100.0);
        assert_eq!(compare_pointer_x(true, 0.0, 1002.0, 750.0), 248.0);
        assert_eq!(compare_pointer_x(true, 0.0, 1002.0, 500.5), 500.0);
        assert_eq!(compare_pointer_x(true, 0.0, 1002.0, 1200.0), 500.0);
        assert_eq!(compare_pointer_x(false, 0.0, 1002.0, 750.0), 750.0);

        // With a 64 px sidebar the panes split the remaining 938 px:
        // pane width 468, gutter at pane-local 468..470.
        assert_eq!(compare_pointer_x(true, 64.0, 1002.0, 100.0), 36.0);
        assert_eq!(
            compare_pointer_x(true, 64.0, 1002.0, 64.0 + 470.0 + 26.0),
            26.0
        );
        assert_eq!(compare_pointer_x(true, 64.0, 1002.0, 64.0 + 469.0), 468.0);
        // Pointer over the sidebar clamps to the pane's left edge.
        assert_eq!(compare_pointer_x(true, 64.0, 1002.0, 10.0), 0.0);
    }
}
