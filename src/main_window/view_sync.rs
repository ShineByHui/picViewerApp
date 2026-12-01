//! Cross-window view synchronisation.
//!
//! With View → Sync View on, zooming or panning one window applies the same
//! transform to every other main window. Windows usually show different images
//! of different sizes, so the shared value is normalised: the scale (screen
//! pixels per image pixel) plus the pan as a fraction of the displayed image
//! size. Two same-size images line up exactly; differently sized ones keep the
//! same relative framing.

use super::*;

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
        let display_width = width * view.scale;
        let display_height = height * view.scale;
        Some(ViewSignature {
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
            auto_fit: view.auto_fit,
        })
    }

    /// Publish this window's transform when it changed, once per frame.
    ///
    /// Called from `sync_window_state` (before rendering), which already runs
    /// once a frame and is where the viewport is clamped.
    pub(super) fn sync_view_state(&mut self, cx: &mut Context<Self>) {
        if !app_state::state(cx).ui.sync_view {
            // Keep `image`: turning sync back on must not look like an image
            // switch, or the first publish would be swallowed below.
            self.view_sync.last = None;
            return;
        }
        let Some(signature) = self.view_signature() else {
            return;
        };
        let image = self.image_path_ref().map(Path::to_path_buf);
        if self.view_sync.image != image {
            // First frame of a different image: remember the framing so a later
            // zoom can broadcast, but do not move the other windows.
            self.view_sync.image = image;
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
        if !app_state::state(cx).ui.sync_view {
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
        }
        self.view_sync.last = Some(signature);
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
        if enabled && let Some(signature) = self.view_signature() {
            self.view_sync.image = self.image_path_ref().map(Path::to_path_buf);
            self.view_sync.last = Some(signature);
            self.publish_view(signature, cx);
        }
        crate::windows::refresh_menus(cx);
        cx.notify();
    }
}
