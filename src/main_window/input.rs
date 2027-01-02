//! Input handling for the viewer's root element: mouse buttons, drag-pan,
//! wheel and pinch zoom, external file drops, and the Escape key.
//!
//! The bindings themselves stay in [`super::view::render_root`] so one place
//! lists what is wired; the bodies live here so the element tree reads as
//! layout instead of a hundred lines of event code.

use super::{
    DragState, InputSettings, MainWindow, compare_pointer_x, self_focus, viewer_anchor,
    viewer_inset, viewer_size,
};
use crate::app_state;
use gpui_kit::{
    Context, ExternalPaths, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PinchEvent, ScrollEvent, Window,
};

impl MainWindow {
    /// Left press on the viewer: focus, double-click fullscreen, the platform
    /// modifier drags the window, and anything else starts panning the image.
    pub(super) fn on_viewer_left_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self_focus(window, self, cx);
        self.interrupt_view_motion(cx);
        if event.click_count == 2 {
            self.viewport.drag = None;
            self.toggle_full_screen(window, cx);
            return;
        }
        // qView's "Ctrl + drag to move window": the platform modifier (⌘ on
        // macOS, Ctrl elsewhere) drags the whole window instead of panning.
        let ctrl_drag = app_state::state(cx).settings().ctrl_drag_window
            && (event.modifiers.platform || event.modifiers.control);
        if ctrl_drag && !window.is_fullscreen() {
            self.viewport.drag = None;
            window.start_window_move();
            return;
        }
        if self.session.document.is_some() {
            self.viewport.begin_pan_sample();
            self.viewport.drag = Some(DragState {
                last: event.position,
            });
        }
    }

    /// Middle press resets the zoom, like qView.
    pub(super) fn on_viewer_middle_down(
        &mut self,
        _event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.interrupt_view_motion(cx);
        self.reset_zoom(window, cx);
    }

    /// Back/forward mouse buttons step through the folder.
    pub(super) fn on_viewer_step_back(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_file(-1, cx);
    }

    pub(super) fn on_viewer_step_forward(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_file(1, cx);
    }

    /// Right press opens the context menu at the pointer.
    pub(super) fn on_viewer_right_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self_focus(window, self, cx);
        self.interrupt_view_motion(cx);
        self.viewport.drag = None;
        self.open_context_menu_at(event.position, cx);
    }

    /// Pointer motion: the navigator overlay gets the drag first, then the
    /// viewer pans if a left drag is in progress.
    pub(super) fn on_viewer_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_viewer_pointer(
            window,
            (event.position.x.as_f32(), event.position.y.as_f32()),
            cx,
        );
        if self.navigator_drag_move(event, window, cx) {
            return;
        }
        let Some(drag) = self.viewport.drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.viewport.drag = None;
            return;
        }
        let dx = event.position.x.as_f32() - drag.last.x.as_f32();
        let dy = event.position.y.as_f32() - drag.last.y.as_f32();
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        self.viewport.drag = Some(DragState {
            last: event.position,
        });
        let Some((image_width, image_height)) = self
            .session
            .document
            .as_ref()
            .map(|document| (document.meta.width as f32, document.meta.height as f32))
        else {
            return;
        };
        let viewport = self.view_area_size(app_state::state(cx).settings(), window);
        self.viewport.view.pan_by(
            dx,
            dy,
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            image_width,
            image_height,
        );
        self.viewport.record_pan_sample(dx, dy);
        cx.notify();
    }

    /// Track the pointer in viewer-local coordinates for the overlays that
    /// follow it (the loupe lens and the color picker chip). Tracking runs
    /// even while both are off so toggling one on at a stationary cursor shows
    /// it immediately; repaints are scheduled only while one of them is on.
    fn update_viewer_pointer(
        &mut self,
        window: &Window,
        pointer: (f32, f32),
        cx: &mut Context<Self>,
    ) {
        let (menu_bar_enabled, hide_titlebar) = {
            let settings = app_state::state(cx).settings();
            (settings.menu_bar_enabled, settings.hide_titlebar)
        };
        let inset = viewer_inset(window, menu_bar_enabled, hide_titlebar);
        let local = (pointer.0, pointer.1 - inset);
        if self.viewer_pointer != Some(local) {
            self.viewer_pointer = Some(local);
            if self.loupe.active || self.picker.active {
                cx.notify();
            }
        }
    }

    /// Release ends both the pan and the navigator drag (also when the pointer
    /// leaves the window). A panned image keeps coasting at the release speed.
    pub(super) fn on_viewer_drag_end(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panning = self.viewport.drag.take().is_some();
        self.navigator.drag = None;
        if panning {
            let (vx, vy) = self.viewport.take_pan_velocity();
            self.start_pan_inertia(vx, vy, cx);
        }
    }

    /// Wheel/trackpad: pan or zoom according to the settings, never both.
    pub(super) fn on_viewer_scroll(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.handle_scroll(event, window, cx);
        cx.stop_propagation();
    }

    /// Trackpad pinch always zooms; the anchor follows the cursor when
    /// `cursorzoom` is on.
    pub(super) fn on_viewer_pinch(
        &mut self,
        event: &PinchEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.interrupt_view_motion(cx);
        let factor = (1.0 + event.delta).max(0.05);
        let input = InputSettings::from_settings(app_state::state(cx).settings());
        let anchor = input.cursor_zoom.then(|| {
            let inset = viewer_inset(window, input.menu_bar_enabled, input.hide_titlebar);
            let full_width = viewer_size(input.menu_bar_enabled, input.hide_titlebar, window)
                .width
                .as_f32();
            let pointer_x = event.position.x.as_f32();
            let x = if self.culling.active {
                pointer_x.clamp(
                    0.0,
                    (full_width - super::culling::CULLING_DOCK_WIDTH).max(0.0),
                )
            } else {
                compare_pointer_x(
                    self.compare.active,
                    self.compare_sidebar_inset(),
                    full_width,
                    pointer_x,
                )
            };
            viewer_anchor(x, event.position.y.as_f32(), inset)
        });
        let target = self.viewport.view.scale * factor;
        self.zoom_to_scale(target, anchor, window, cx);
        cx.stop_propagation();
    }

    /// Files dropped on the window open here.
    pub(super) fn on_viewer_drop(
        &mut self,
        paths: &ExternalPaths,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.chrome.file_drag_active = false;
        self.open_dropped_files(paths.paths().to_vec(), cx);
    }

    /// External file drags are translated into `active_drag = ExternalPaths` by
    /// the platform layer, so a typed drag-move listener is the only way to see
    /// the hover before the drop.
    pub(super) fn on_external_drag_move(
        &mut self,
        _event: &gpui_kit::DragMoveEvent<ExternalPaths>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.chrome.file_drag_active {
            self.chrome.file_drag_active = true;
            cx.notify();
        }
    }

    pub(super) fn on_external_drag_exit(
        &mut self,
        _event: &gpui_kit::FileDropEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chrome.file_drag_active {
            self.chrome.file_drag_active = false;
            cx.notify();
        }
    }

    /// Escape unwinds the topmost transient surface: context menu, in-window
    /// menu, full screen, then a running folder scan.
    pub(super) fn on_viewer_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key != "escape" {
            return;
        }
        if self.context_menu.is_some() {
            cx.stop_propagation();
            self.close_context_menu(cx);
        } else if self.chrome.menu_bar.is_some() {
            cx.stop_propagation();
            self.close_menu_bar_menu(cx);
        } else if window.is_fullscreen() {
            cx.stop_propagation();
            self.toggle_full_screen(window, cx);
        } else if self.session.folder_scan.is_scanning() {
            cx.stop_propagation();
            self.cancel_folder_scan(cx);
        }
    }
}
