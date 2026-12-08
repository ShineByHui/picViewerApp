use super::{MainWindow, RenderSettings, WindowTitleKey, menu_bar, viewer_size};
use crate::app_state::AppState;
use crate::{app_state, viewport};
use gpui_kit::{Bounds, Context, Pixels, SharedString, Size, Window, point, px, size};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Guide window size while the empty state is idle.
///
/// The width is 40% of the display's usable area and the height follows the
/// display's own aspect, so the window reads as a scaled-down screen instead of
/// a tall box: 512×320 on a 1280×800 logical display, 720×450 on a 1920×1200
/// one. Picview's guide window is 544×500; this port draws the title bar and
/// the in-window menu bar inside the same box and also carries a recent-files
/// strip, so each axis keeps a floor to stay on screen.
const GUIDE_SCREEN_WIDTH_RATIO: f32 = 0.40;
/// Caps keep very large displays from opening a guide window the size of a
/// document window; floors keep the page's icon, hint, button and recent
/// strip inside the frame on small ones.
const GUIDE_MAX_WIDTH: f32 = 720.;
const GUIDE_MAX_HEIGHT: f32 = 720.;
const GUIDE_MIN_WIDTH: f32 = 360.;
const GUIDE_MIN_HEIGHT: f32 = 300.;

/// Window size for the fixed-size guide page, in logical pixels.
///
/// The width is `available_width * 40%`, capped and floored; the height keeps
/// the display's aspect. Both axes are also limited by the display itself. A
/// missing display size falls back to the caps and a 16:10 aspect.
pub(crate) fn guide_window_size(available_width: f32, available_height: f32) -> Size<Pixels> {
    fn axis(available: f32, ratio: f32, cap: f32, floor: f32) -> f32 {
        if !available.is_finite() || available <= 0. {
            return cap;
        }
        (available * ratio)
            .min(cap)
            .max(floor.min(available))
            .round()
    }
    let known = available_width.is_finite()
        && available_width > 0.
        && available_height.is_finite()
        && available_height > 0.;
    let width = axis(
        available_width,
        GUIDE_SCREEN_WIDTH_RATIO,
        GUIDE_MAX_WIDTH,
        GUIDE_MIN_WIDTH,
    );
    let height = if known {
        (width * (available_height / available_width))
            .min(GUIDE_MAX_HEIGHT)
            .max(GUIDE_MIN_HEIGHT.min(available_height))
            .round()
    } else {
        (width * 0.625).min(GUIDE_MAX_HEIGHT).round()
    };
    size(px(width), px(height))
}

/// The frame to restore when an image is opened out of the fixed-size guide:
/// the last ordinary window frame from the settings, not the guide window.
///
/// The window is created at the guide size when the setting is on, so its
/// current bounds are the guide window itself; resizing to those would leave
/// the image cramped in the guide frame.
fn guide_restore_bounds(cx: &gpui_kit::App, window: &Window) -> Bounds<Pixels> {
    app_state::state(cx)
        .prefs
        .window_geometry
        .as_ref()
        .filter(|geometry| geometry.width >= 160. && geometry.height >= 120.)
        .map(|geometry| {
            Bounds::new(
                point(px(geometry.x), px(geometry.y)),
                size(px(geometry.width), px(geometry.height)),
            )
        })
        .unwrap_or_else(|| window.bounds())
}

/// Native window chrome: titlebar, represented file, geometry and menu bar.
pub(super) struct WindowChrome {
    /// The menu bar dropdown that is open, if any (Windows/Linux only).
    pub(super) menu_bar: Option<menu_bar::MenuBarState>,
    /// Laid-out bounds of the menu bar labels, captured during prepaint.
    pub(super) menu_bar_bounds: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    pub(super) applied_represented: Option<Option<PathBuf>>,
    pub(super) pending_geometry: Option<crate::settings::WindowGeometry>,
    pub(super) last_window_bounds: Option<(f32, f32, f32, f32)>,
    /// Content area of the last rendered frame (logical pixels) and its scale
    /// factor. A load uses these to build its display-sized texture before the
    /// document is swapped in, so the previous image stays on screen until the
    /// new one is ready.
    pub(super) last_viewport_size: Option<(f32, f32)>,
    pub(super) last_scale_factor: f32,
    pub(super) pending_window_resize: bool,
    pub(super) first_image_loaded: bool,
    pub(super) launched_with_image: bool,
    pub(super) resize_suppressed: bool,
    /// Guide page mode: fixed-size, non-resizable window while idle empty
    /// (only when the "Fixed-size guide page" setting is on).
    pub(super) guide_active: bool,
    pub(super) guide_saved_bounds: Option<Bounds<Pixels>>,
    pub(super) first_frame: bool,
    /// Re-publishes menu state when this window gains or loses focus, so the
    /// native menu follows the active main window without doing that work on
    /// every repaint.
    pub(super) activation_subscription: Option<gpui_kit::Subscription>,
    /// Keeps `playback.window_visible` in step with the platform's presentation
    /// state (minimized, fully covered, on another Space, sleeping display).
    pub(super) visibility_subscription: Option<gpui_kit::Subscription>,
    pub(super) applied_dark_mode: Option<bool>,
    pub(super) window_title_key: Option<WindowTitleKey>,
    /// True while an external file drag hovers this window; drives the drop hint.
    pub(super) file_drag_active: bool,
}

impl Default for WindowChrome {
    fn default() -> Self {
        Self {
            menu_bar: None,
            menu_bar_bounds: Rc::new(RefCell::new(Vec::new())),
            applied_represented: None,
            pending_geometry: None,
            last_window_bounds: None,
            last_viewport_size: None,
            last_scale_factor: 1.0,
            pending_window_resize: false,
            first_image_loaded: false,
            launched_with_image: false,
            resize_suppressed: false,
            guide_active: false,
            guide_saved_bounds: None,
            first_frame: true,
            activation_subscription: None,
            visibility_subscription: None,
            applied_dark_mode: None,
            window_title_key: None,
            file_drag_active: false,
        }
    }
}

impl MainWindow {
    /// Flip the window's keep-above state. The token identifies this window even
    /// when it is not the key window (the title bar button or a Window-menu
    /// entry can target a background main window).
    pub(super) fn toggle_always_on_top(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.always_on_top = !self.always_on_top;
        crate::platform::current()
            .set_always_on_top(crate::ui::window::window_token(window), self.always_on_top);
        self.publish_menu_state(cx);
        cx.notify();
    }

    /// Apply the window-level side effects for this frame (chrome, geometry,
    /// title, viewport fit) and return the settings snapshot and fullscreen
    /// state the element tree needs.
    ///
    /// Everything here used to live at the top of `render`; keeping it in one
    /// named place makes it obvious which work is a state transition and which
    /// is pure element building (see `view::render_root`).
    pub(super) fn sync_window_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (RenderSettings, bool) {
        if self.chrome.first_frame {
            self.chrome.first_frame = false;
            crate::ui::window::install_main_window_close(window, cx);
            window.focus(&self.focus_handle, cx);
            self.chrome.activation_subscription =
                Some(cx.observe_window_activation(window, |this, window, cx| {
                    if window.is_window_active() {
                        cx.global_mut::<AppState>().windows.active_main = Some(cx.entity());
                    }
                    this.publish_menu_state(cx);
                }));
            self.playback.window_visible = window.is_visible();
            let this = cx.entity();
            self.chrome.visibility_subscription = Some(window.observe_window_visibility(
                move |visibility, _window, cx| {
                    let visible = visibility.is_visible();
                    this.update(cx, |this, _cx| this.playback.window_visible = visible);
                },
            ));
            // The initial activation happened before the observer was in
            // place; publish once so the first frame still owns the menus.
            self.publish_menu_state(cx);
        }

        let settings = RenderSettings::from_settings(app_state::state(cx).settings());
        // Compare by borrow: this runs every frame. Clone the path only when
        // the represented file actually changes.
        let current_file = self.session.file_path();
        let represented_matches = match (&self.chrome.applied_represented, current_file) {
            (Some(Some(applied)), Some(current)) => applied.as_path() == current,
            (Some(None), None) => true,
            _ => false,
        };
        if window.is_window_active() && !represented_matches {
            crate::platform::current().set_represented_file(current_file);
            self.chrome.applied_represented = Some(current_file.map(Path::to_path_buf));
        }
        let bounds = window.bounds();
        let key = (
            bounds.origin.x.as_f32(),
            bounds.origin.y.as_f32(),
            bounds.size.width.as_f32(),
            bounds.size.height.as_f32(),
        );
        if !window.is_fullscreen()
            && self.chrome.last_window_bounds != Some(key)
            && !self.chrome.guide_active
        {
            self.chrome.last_window_bounds = Some(key);
            self.schedule_geometry_save(bounds, cx);
        }

        if self.chrome.pending_window_resize {
            self.chrome.pending_window_resize = false;
            if !window.is_fullscreen() {
                let content_size = window.viewport_size();
                let (screen_size, available_size) = window
                    .display(cx)
                    .map(|display| (display.bounds().size, display.visible_bounds().size))
                    .unwrap_or((content_size, content_size));
                // qView deducts the window frame (titlebar and borders) from
                // the available area before fitting the image.
                let frame_inset = size(
                    px((bounds.size.width.as_f32() - content_size.width.as_f32()).max(0.0)),
                    px((bounds.size.height.as_f32() - content_size.height.as_f32()).max(0.0)),
                );
                if let Some(window_size) = self.desired_window_size(
                    &settings,
                    window.scale_factor(),
                    screen_size,
                    available_size,
                    frame_inset,
                    if crate::ui::title_bar::glass_enabled(window, settings.hide_titlebar) {
                        0.
                    } else {
                        crate::ui::title_bar::main_inset(window, settings.hide_titlebar)
                    },
                ) {
                    window.resize(window_size);
                }
            }
        }

        let viewport_size = viewer_size(settings.menu_bar_enabled, settings.hide_titlebar, window);
        self.chrome.last_viewport_size =
            Some((viewport_size.width.as_f32(), viewport_size.height.as_f32()));
        self.chrome.last_scale_factor = window.scale_factor();
        if let Some((image_width, image_height)) = self
            .session
            .document
            .as_ref()
            .map(|document| (document.meta.width as f32, document.meta.height as f32))
        {
            let fit = viewport::fit_scale(
                viewport_size.width.as_f32(),
                viewport_size.height.as_f32(),
                image_width,
                image_height,
                settings.crop_mode,
                settings.past_actual_size_enabled,
                window.scale_factor(),
            );
            self.viewport.view.update_fit(fit);
            self.viewport.view.clamp_pan(
                viewport_size.width.as_f32(),
                viewport_size.height.as_f32(),
                image_width,
                image_height,
            );
            // qView regenerates the scaled pixmap whenever the zoom changes;
            // debounce so dragging the window does not thrash the CPU.
            let zoom = self.viewport.view.scale;
            let scale_factor = window.scale_factor();
            if self
                .session
                .document
                .as_ref()
                .is_some_and(|document| document.needs_full_resolution(zoom, scale_factor))
            {
                self.start_proxy_upgrade(cx);
            }
            self.maybe_downgrade_proxy(zoom, scale_factor, cx);
            let zoom_key = (zoom.to_bits(), scale_factor.to_bits());
            // While the proxy swap is being prepared, scaling the
            // full-resolution document for this zoom would only be discarded.
            if !self.session.proxy.is_downgrading() && self.resample.last_zoom != Some(zoom_key) {
                // A new document (last_zoom was reset) builds its first texture
                // in the background; loads normally prescale it before the
                // swap, so this only runs when the window changed meanwhile.
                // Later zoom changes debounce and resample in the background.
                let first = self.resample.last_zoom.is_none();
                self.resample.last_zoom = Some(zoom_key);
                if first {
                    self.resample.request_resample(
                        scale_factor,
                        zoom,
                        self.session.document.as_ref(),
                        &mut self.playback,
                        cx,
                    );
                } else {
                    self.resample.schedule_resample(scale_factor, cx);
                }
            }
        }
        // Publish this window's zoom/pan when View → Sync View is on. Placed
        // after the clamp above so the shared value is the one actually on
        // screen.
        self.sync_view_state(cx);
        self.sync_navigator(&settings, window, cx);
        self.sync_empty_state(window, cx);
        self.sync_sidebar(&settings, window, cx);
        // Optional Picview-style guide window: fixed-size and not resizable
        // while idle empty; opening an image restores the size the user had
        // before. Its size is never written to the saved geometry. With the
        // setting off the guide page simply fills the current window.
        let idle_empty = self.session.document.is_none()
            && !self.session.is_loading()
            && self.session.image_error.is_none();
        let guide_fixed = settings.guide_fixed_size_enabled && idle_empty;
        if guide_fixed && !self.chrome.guide_active {
            self.chrome.guide_active = true;
            // Restore the frame the user had before the guide took over. The
            // window may already be created at the guide size, in which case
            // its current bounds are the guide window and the saved frame is
            // the only useful value left.
            self.chrome.guide_saved_bounds = Some(guide_restore_bounds(cx, window));
            crate::ui::window::set_resizable(window, false);
            let available = window
                .display(cx)
                .map(|display| display.visible_bounds().size)
                .unwrap_or_else(|| window.viewport_size());
            let target = guide_window_size(available.width.as_f32(), available.height.as_f32());
            // A stale instance keeps the window it was created with, so this
            // line is the quick way to tell an applied resize from a second
            // process that only forwarded its arguments.
            crate::log_debug!(
                "guide window: {:.0}x{:.0} on a {:.0}x{:.0} display",
                target.width.as_f32(),
                target.height.as_f32(),
                available.width.as_f32(),
                available.height.as_f32(),
            );
            window.resize(target);
        } else if !guide_fixed && self.chrome.guide_active {
            self.chrome.guide_active = false;
            crate::ui::window::set_resizable(window, true);
            if let Some(bounds) = self.chrome.guide_saved_bounds.take() {
                window.resize(bounds.size);
            }
        }
        if self.chrome.applied_dark_mode != Some(settings.force_dark_mode) {
            self.chrome.applied_dark_mode = Some(settings.force_dark_mode);
            crate::ui::window::set_dark_appearance(window, settings.force_dark_mode);
        }
        let (position, count) = self
            .session
            .folder
            .as_ref()
            .map(|folder| (folder.index() + 1, folder.len()))
            .unwrap_or((1, 1));
        let scanning = self.session.folder.is_none() && self.session.folder_scan.is_scanning();
        let scan_progress = self.session.folder_scan.progress();
        // A step advances the folder cursor immediately, but the new name,
        // dimensions and file size only arrive with the document. Publishing the
        // title in between writes it twice per step — the counter jumps to the
        // new position while the name still belongs to the previous image, then
        // the name catches up 100-500 ms later. That is what makes a slideshow's
        // counter look like it speeds up and stalls. qView keeps the old title
        // until the pixmap is in place (`waitingOnLoad`); hold it here too, as
        // long as there is a previous image whose title can stay on screen.
        let waiting_over_previous = self.session.is_loading()
            && self.session.pending_path.is_some()
            && self.session.document.is_some();
        let title_key = WindowTitleKey {
            has_image: self.session.origin.is_some(),
            titlebar_mode: settings.titlebar_mode,
            name: self.session.title_text.clone(),
            position,
            count,
            scanning,
            scan_progress,
            width: self.session.image_width,
            height: self.session.image_height,
            size_bytes: self.session.image_size_bytes,
        };
        if !waiting_over_previous && self.chrome.window_title_key.as_ref() != Some(&title_key) {
            let title = self.window_title(&settings);
            window.set_window_title(&title);
            self.chrome.window_title_key = Some(title_key);
        }
        let fullscreen = window.is_fullscreen();
        self.commands.fullscreen = fullscreen;
        (settings, fullscreen)
    }
}

impl MainWindow {
    pub(super) fn window_title(&self, settings: &RenderSettings) -> SharedString {
        if self.session.origin.is_some() {
            let name = self.session.title_text.clone();
            let (position, count) = self
                .session
                .folder
                .as_ref()
                .map(|folder| (folder.index() + 1, folder.len()))
                .unwrap_or((1, 1));
            // While a new folder is being scanned there is no position yet;
            // "1/1" would look like the folder has a single image.
            let position_label =
                if self.session.folder.is_none() && self.session.folder_scan.is_scanning() {
                    let label = crate::i18n::t("Scanning...").to_string();
                    match self.session.folder_scan.progress() {
                        Some((done, total)) if total > 0 => format!("{label} {done}/{total}"),
                        _ => label,
                    }
                } else {
                    format!("{position}/{count}")
                };
            match settings.titlebar_mode {
                0 => crate::theme::app_title().into(),
                1 => name,
                2 => format!("{position_label} - {name}").into(),
                3 => format!(
                    "{position_label} - {name} - {}x{} - {} - {}",
                    self.session.image_width,
                    self.session.image_height,
                    crate::ui::format::format_bytes(self.session.image_size_bytes),
                    crate::theme::app_title()
                )
                .into(),
                _ => crate::theme::app_title().into(),
            }
        } else {
            crate::theme::app_title().into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_starts_on_first_frame() {
        let chrome = WindowChrome::default();
        assert!(chrome.first_frame);
        assert!(!chrome.launched_with_image);
        assert!(chrome.menu_bar_bounds.borrow().is_empty());
    }

    #[test]
    fn guide_window_follows_the_display_within_cap_and_floor() {
        // 40% of the width, and the display's own aspect.
        let wide = guide_window_size(1280., 800.);
        assert_eq!(wide.width.as_f32(), 512.);
        assert_eq!(wide.height.as_f32(), 320.);

        // A roomy display is capped on the width, and the height keeps the
        // same aspect instead of drifting.
        let big = guide_window_size(1920., 1200.);
        assert_eq!(big.width.as_f32(), 720.);
        assert_eq!(big.height.as_f32(), 450.);

        // A very short display keeps the page's height floor.
        let short = guide_window_size(1920., 500.);
        assert_eq!(short.width.as_f32(), 720.);
        assert_eq!(short.height.as_f32(), 300.);

        // A display smaller than the floor uses the display instead of
        // overflowing it.
        let tiny = guide_window_size(300., 200.);
        assert_eq!(tiny.width.as_f32(), 300.);
        assert_eq!(tiny.height.as_f32(), 200.);

        // A missing display size falls back to the cap and a 16:10 aspect.
        let unknown = guide_window_size(f32::NAN, 0.);
        assert_eq!(unknown.width.as_f32(), 720.);
        assert_eq!(unknown.height.as_f32(), 450.);
    }
}
