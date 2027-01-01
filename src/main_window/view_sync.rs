//! Cross-window view synchronisation.
//!
//! With View → Sync View on, zooming or panning one window applies the same
//! transform to every other main window. Windows usually show different images
//! of different sizes, so the shared value is normalised: the scale (screen
//! pixels per image pixel) plus the pan as a fraction of the displayed image
//! size. Two same-size images line up exactly; differently sized ones keep the
//! same relative framing.
//!
//! A receiving window clamps the value to its own viewport and keeps the result
//! local: only the window the user is driving defines the shared framing, so a
//! partner with less room to pan never pulls the source back.

use super::MainWindow;
use crate::app_state;
use crate::app_state::AppState;
use crate::viewport::ViewState;
use gpui_kit::Context;
use std::path::{Path, PathBuf};

/// The transform shared between windows.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct ViewSignature {
    scale: f32,
    /// Pan as a fraction of the displayed image width/height.
    pan_u: f32,
    pan_v: f32,
    /// The source was fit-to-window, so receivers should fit their own viewport
    /// rather than copy a scale that belongs to another window's size.
    auto_fit: bool,
}

/// Tolerance for "the same transform". Rendering re-derives the transform every
/// frame and pan gets clamped, so exact float equality would bounce updates
/// between windows forever.
const EPSILON: f32 = 1e-3;

impl ViewSignature {
    /// Derive the shared transform from one window's viewport.
    fn of(view: &ViewState, image_width: f32, image_height: f32) -> Self {
        // Fit-to-window is a shared *state*, not a shared scale: each window
        // fits its own viewport, so the scales differ by design. Publishing
        // them would make two differently sized windows bounce the value back
        // and forth every frame, so the signature is constant while fitting.
        if view.auto_fit {
            return Self {
                scale: 1.0,
                pan_u: 0.0,
                pan_v: 0.0,
                auto_fit: true,
            };
        }
        let display_width = image_width * view.scale;
        let display_height = image_height * view.scale;
        Self {
            scale: view.scale,
            pan_u: if display_width > 0.0 {
                view.pan_x / display_width
            } else {
                0.0
            },
            pan_v: if display_height > 0.0 {
                view.pan_y / display_height
            } else {
                0.0
            },
            auto_fit: false,
        }
    }

    fn approx_eq(self, other: Self) -> bool {
        let scale_tolerance = EPSILON * self.scale.abs().max(1.0);
        (self.scale - other.scale).abs() <= scale_tolerance
            && (self.pan_u - other.pan_u).abs() <= EPSILON
            && (self.pan_v - other.pan_v).abs() <= EPSILON
            && self.auto_fit == other.auto_fit
    }
}

#[derive(Default)]
pub(super) struct ViewSyncState {
    /// Last transform this window published or applied. Without it a window
    /// would re-broadcast the value it just received and the pair would
    /// ping-pong every frame.
    last: Option<ViewSignature>,
    /// Image the last transform belongs to. Switching images must not drag the
    /// other windows to the new image's default framing.
    image: Option<PathBuf>,
}

impl MainWindow {
    fn view_signature(&self) -> Option<ViewSignature> {
        let document = self.session.document.as_ref()?;
        let width = document.meta.width as f32;
        let height = document.meta.height as f32;
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let view = &self.viewport.view;
        Some(ViewSignature::of(view, width, height))
    }

    /// Publish this window's transform when it changed, once per frame.
    ///
    /// Called from `sync_window_state` (before rendering), which already runs
    /// once a frame and is where the viewport is clamped.
    pub(super) fn sync_view_state(&mut self, cx: &mut Context<Self>) {
        // Compare mode runs a pane-local transform; keep it out of the shared
        // cross-window framing while comparing.
        if self.compare.active {
            self.view_sync.last = None;
            return;
        }
        if !app_state::state(cx).ui.sync_view {
            // Keep `image`: turning sync back on must not look like an image
            // switch, or the first publish would be swallowed below.
            self.view_sync.last = None;
            return;
        }
        let Some(signature) = self.view_signature() else {
            return;
        };
        // Compare against the cached path without allocating: this runs every
        // frame, and cloning a PathBuf per frame just to compare is waste.
        let image_changed = match (self.view_sync.image.as_deref(), self.image_path_ref()) {
            (Some(cached), Some(current)) => cached != current,
            (None, None) => false,
            _ => true,
        };
        if image_changed {
            self.view_sync.image = self.image_path_ref().map(Path::to_path_buf);
            self.view_sync.last = Some(signature);
            return;
        }
        if self
            .view_sync
            .last
            .is_some_and(|last| last.approx_eq(signature))
        {
            return;
        }
        self.view_sync.last = Some(signature);
        self.publish_view(signature, cx);
    }

    /// Push a transform to every other main window.
    fn publish_view(&mut self, signature: ViewSignature, cx: &mut Context<Self>) {
        let own_id = cx.entity().entity_id();
        let others: Vec<_> = app_state::state(cx)
            .windows
            .main_windows
            .iter()
            .filter(|view| view.entity_id() != own_id)
            .cloned()
            .collect();
        for view in others {
            view.update(cx, |other, cx| other.apply_view_sync(signature, cx));
        }
    }

    fn apply_view_sync(&mut self, signature: ViewSignature, cx: &mut Context<Self>) {
        if self.compare.active || !app_state::state(cx).ui.sync_view {
            return;
        }
        let Some(document) = self.session.document.as_ref() else {
            return;
        };
        let width = document.meta.width as f32;
        let height = document.meta.height as f32;
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        // The incoming framing replaces any local transition or glide.
        self.viewport.cancel_motion();
        if signature.auto_fit {
            // Each window fits its own viewport; `sync_window_state` recomputes
            // the scale from this window's size.
            self.viewport.view.auto_fit = true;
        } else {
            let scale = signature.scale.max(0.0001);
            self.viewport.view.scale = scale;
            self.viewport.view.pan_x = signature.pan_u * width * scale;
            self.viewport.view.pan_y = signature.pan_v * height * scale;
            self.viewport.view.auto_fit = false;
            // Clamp against this window's own limits *before* recording what was
            // applied. `sync_window_state` clamps again every frame, and the
            // difference that clamp leaves behind would otherwise look like a
            // local edit on the next frame and be broadcast back. The tightest
            // window then wins every round — a window that fits the whole image
            // has no pan at all, so it would snap its partner back to the centre.
            if let Some((view_width, view_height)) = self.chrome.last_viewport_size {
                self.viewport
                    .view
                    .clamp_pan(view_width, view_height, width, height);
            }
        }
        // Record what is actually on screen, not what was requested: the next
        // frame derives its signature from the same state, so a clamp cannot be
        // mistaken for a change this window should publish.
        let applied = self.view_signature().or(Some(signature));
        self.view_sync.last = applied;
        self.view_sync.image = self.image_path_ref().map(Path::to_path_buf);
        cx.notify();
    }

    pub(super) fn toggle_sync_view(&mut self, cx: &mut Context<Self>) {
        let enabled = {
            let state = cx.global_mut::<AppState>();
            state.ui.sync_view = !state.ui.sync_view;
            state.ui.sync_view
        };
        // Turning it on aligns the other windows to this one right away; turning
        // it off leaves every window where it is.
        self.view_sync.last = None;
        if enabled {
            if let Some(signature) = self.view_signature() {
                self.view_sync.image = self.image_path_ref().map(Path::to_path_buf);
                self.view_sync.last = Some(signature);
                self.publish_view(signature, cx);
            }
            if app_state::state(cx).windows.main_windows.len() < 2 {
                self.show_toast(
                    crate::i18n::t("Sync View requires at least two windows."),
                    cx,
                );
            }
        }
        crate::windows::refresh_menus(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(scale: f32, pan_x: f32, auto_fit: bool) -> ViewState {
        ViewState {
            scale,
            pan_x,
            pan_y: 0.0,
            auto_fit,
        }
    }

    #[test]
    fn fitting_windows_agree_regardless_of_their_scale() {
        // Two windows of different sizes fit the same image at different
        // scales; the shared signature must still match or they bounce.
        let small = ViewSignature::of(&view(0.75, 0.0, true), 400.0, 300.0);
        let large = ViewSignature::of(&view(2.25, 0.0, true), 400.0, 300.0);
        assert!(small.approx_eq(large));
    }

    #[test]
    fn manual_zoom_shares_scale_and_pan_ratio() {
        let a = ViewSignature::of(&view(2.0, 100.0, false), 400.0, 300.0);
        let b = ViewSignature::of(&view(2.0, 100.0, false), 400.0, 300.0);
        assert!(a.approx_eq(b));

        let panned = ViewSignature::of(&view(2.0, 200.0, false), 400.0, 300.0);
        assert!(!a.approx_eq(panned), "a different pan must broadcast");
    }

    #[test]
    fn different_image_sizes_keep_the_same_relative_framing() {
        // The same 10% pan on a 400 px and an 800 px image is a different
        // pixel offset but the same signature.
        let small = ViewSignature::of(&view(1.0, 40.0, false), 400.0, 300.0);
        let large = ViewSignature::of(&view(1.0, 80.0, false), 800.0, 600.0);
        assert!(small.approx_eq(large));
    }
}
