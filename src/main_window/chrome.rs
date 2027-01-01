use super::{MainWindow, RenderSettings, WindowTitleKey, menu_bar, viewer_size};
use crate::app_state::AppState;
use crate::{app_state, viewport};
use gpui_kit::{Bounds, Context, Pixels, SharedString, Size, Window, point, px, size};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Guide window size while the empty state is idle.
///
/// The guide keeps a fixed box on every display. It starts from Picview's
/// 544×500 and trims 40 px of height: this port draws its own title bar and
/// in-window menu bar inside the same box, and 500 left the icon block floating
/// with a wide gap above the recent strip. The box is only ever scaled down
/// (both axes by the same factor) when the display cannot hold it; it is never
/// widened to a percentage of the screen and its height never follows the
/// display's own aspect.
const GUIDE_BASE_WIDTH: f32 = 544.;
const GUIDE_BASE_HEIGHT: f32 = 460.;

/// Frame used when an image is opened from the guide but no ordinary window
/// geometry survived (fresh config, or the guide frame was saved by an older
/// build). Matches the default used when the app opens without a frame.
const DEFAULT_WINDOW_WIDTH: f32 = 640.;
const DEFAULT_WINDOW_HEIGHT: f32 = 480.;

/// Window size for the fixed-size guide page, in logical pixels.
///
/// The designed 544×500 box is scaled as a whole to fit the display's usable
/// area and never enlarged, so its aspect is identical on every screen. A
/// missing display size falls back to the designed box.
pub(crate) fn guide_window_size(available_width: f32, available_height: f32) -> Size<Pixels> {
    let known = available_width.is_finite()
        && available_width > 0.
        && available_height.is_finite()
        && available_height > 0.;
    if !known {
        return size(px(GUIDE_BASE_WIDTH), px(GUIDE_BASE_HEIGHT));
    }
    let scale = (available_width / GUIDE_BASE_WIDTH)
        .min(available_height / GUIDE_BASE_HEIGHT)
        .min(1.);
    size(
        px((GUIDE_BASE_WIDTH * scale).round()),
        px((GUIDE_BASE_HEIGHT * scale).round()),
    )
}
/// The frame to restore when an image is opened out of the fixed-size guide,
/// and whether the window should come back maximized.
///
/// Older builds could persist the guide frame or the maximized frame as the
/// saved geometry, so a geometry matching this display's guide box is replaced
/// with the default frame, and one matching a display's work area is restored
/// as maximized (its ordinary frame is lost, so the default frame is used).
/// Comparing against those targets (not the window's current bounds) also
/// covers turning the setting on while an ordinary window is already open. The
/// saved frame passes through the same reachability check used when a window
/// is created from it.
fn guide_restore_bounds(
    cx: &gpui_kit::App,
    window: &Window,
    guide_target: Size<Pixels>,
) -> (Bounds<Pixels>, bool) {
    let default_bounds = default_frame_at((
        window.bounds().origin.x.as_f32(),
        window.bounds().origin.y.as_f32(),
    ));
    let saved = app_state::state(cx)
        .prefs
        .window_geometry
        .as_ref()
        .filter(|geometry| geometry.width >= 160. && geometry.height >= 120.)
        .filter(|geometry| {
            let width_diff = (geometry.width - guide_target.width.as_f32()).abs();
            let height_diff = (geometry.height - guide_target.height.as_f32()).abs();
            width_diff > 1. || height_diff > 1.
        });
    let Some(saved) = saved else {
        return (default_bounds, false);
    };
    let frame = (saved.x, saved.y, saved.width, saved.height);
    let displays = visible_frames(cx);
    let primary = cx.primary_display();
    let reachable = |frame| match primary.as_ref() {
        Some(primary) => crate::windows::reachable_window_bounds(
            frame,
            &displays,
            visible_frame(primary.as_ref()),
        ),
        None => frame,
    };
    if saved.maximized {
        // The frame stored next to the flag is the restore frame.
        let (x, y, width, height) = reachable(frame);
        return (
            Bounds::new(point(px(x), px(y)), size(px(width), px(height))),
            true,
        );
    }
    if looks_maximized(&frame, &displays) {
        // Written by a build that saved the maximized frame itself; there is no
        // ordinary frame to return to, so maximize with the default one.
        return (default_bounds, true);
    }
    let (x, y, width, height) = reachable(frame);
    (
        Bounds::new(point(px(x), px(y)), size(px(width), px(height))),
        false,
    )
}

/// Heuristic for a geometry saved while maximized: it spans a display's work
/// area width from its left edge and is nearly as tall (the title bar and
/// borders account for the difference).
pub(super) fn looks_maximized(
    frame: &(f32, f32, f32, f32),
    displays: &[(f32, f32, f32, f32)],
) -> bool {
    let (x, _y, width, height) = *frame;
    displays.iter().any(|&(vx, _vy, vw, vh)| {
        (x - vx).abs() <= 2. && (width - vw).abs() <= 2. && height >= vh - 100.
    })
}

/// Visible frames of every display, in the same (logical) space as the saved
/// window geometry.
pub(super) fn visible_frames(cx: &gpui_kit::App) -> Vec<(f32, f32, f32, f32)> {
    cx.displays()
        .iter()
        .map(|display| visible_frame(display.as_ref()))
        .collect()
}

/// Default ordinary frame at `origin`, used when the saved geometry only holds
/// a guide or maximized frame.
pub(super) fn default_frame_at(origin: (f32, f32)) -> Bounds<Pixels> {
    Bounds::new(
        point(px(origin.0), px(origin.1)),
        size(px(DEFAULT_WINDOW_WIDTH), px(DEFAULT_WINDOW_HEIGHT)),
    )
}

fn visible_frame(display: &dyn gpui_kit::PlatformDisplay) -> (f32, f32, f32, f32) {
    let bounds = display.visible_bounds();
    (
        bounds.origin.x.as_f32(),
        bounds.origin.y.as_f32(),
        bounds.size.width.as_f32(),
        bounds.size.height.as_f32(),
    )
}

/// Native window chrome: titlebar, represented file, geometry and menu bar.
pub(super) struct WindowChrome {
    /// The menu bar dropdown that is open, if any (Windows/Linux only).
    pub(super) menu_bar: Option<menu_bar::MenuBarState>,
    /// Laid-out bounds of the menu bar labels, captured during prepaint.
    pub(super) menu_bar_bounds: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    pub(super) applied_represented: Option<Option<PathBuf>>,
    pub(super) pending_geometry: Option<crate::settings::WindowGeometry>,
    pub(super) last_window_bounds: Option<(f32, f32, f32, f32, bool)>,
    /// The last ordinary (non-maximized) frame. Kept because GPUI's maximized
    /// `WindowBounds` converts the restore rect with the maximized border
    /// offsets on Windows, which is off by the frame thickness.
    pub(super) last_normal_bounds: Option<Bounds<Pixels>>,
    /// Frames left to apply a maximized launch. GPUI shows the window after
    /// creation and can discard a maximize sent too early, so retry briefly.
    pub(super) launch_maximize_attempts: u8,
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
    /// Whether the frame in `guide_saved_bounds` was maximized.
    pub(super) guide_saved_maximized: bool,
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
            last_normal_bounds: None,
            launch_maximize_attempts: 0,
            last_viewport_size: None,
            last_scale_factor: 1.0,
            pending_window_resize: false,
            first_image_loaded: false,
            launched_with_image: false,
            resize_suppressed: false,
            guide_active: false,
            guide_saved_bounds: None,
            guide_saved_maximized: false,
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
            self.auto_reload.set_visible(self.playback.window_visible);
            let this = cx.entity();
            self.chrome.visibility_subscription = Some(window.observe_window_visibility(
                move |visibility, _window, cx| {
                    let visible = visibility.is_visible();
                    this.update(cx, |this, _cx| {
                        this.playback.window_visible = visible;
                        this.auto_reload.set_visible(visible);
                    });
                },
            ));
            // The initial activation happened before the observer was in
            // place; publish once so the first frame still owns the menus.
            self.publish_menu_state(cx);
        }

        let settings = RenderSettings::from_settings(app_state::state(cx).settings());
        // The idle guide is a temporary frame: it must never be persisted as
        // the window geometry, and opening an image restores the previous
        // frame. Computed before the geometry block because that block runs
        // while `guide_active` is still false on the guide's first frame.
        let idle_empty = self.session.document.is_none()
            && !self.session.is_loading()
            && self.session.image_error.is_none();
        let guide_fixed = settings.guide_fixed_size_enabled && idle_empty;
        // Restore a maximized launch before anything reads the window's frame:
        // GPUI creates the window at the saved bounds but its Windows frame
        // conversion is off by the title-bar share, so this also re-applies the
        // exact saved frame. Retry for a few frames because an early maximize
        // can be discarded when GPUI shows the window.
        if self.chrome.launch_maximize_attempts > 0 {
            if window.is_maximized() || guide_fixed {
                self.chrome.launch_maximize_attempts = 0;
            } else {
                if let Some(frame) = self.chrome.last_normal_bounds {
                    crate::ui::window::apply_window_frame(window, frame, true);
                } else {
                    crate::ui::window::set_maximized(window, true);
                }
                // Refresh the frame snapshot the fit below reads, for the same
                // reason as the guide restore: the platform resize callback
                // cannot re-enter this frame.
                window.bounds_changed(cx);
                self.chrome.launch_maximize_attempts -= 1;
            }
        }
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
        // Persist the last ordinary frame plus the maximized flag. GPUI's
        // `WindowBounds::Maximized` on Windows derives the restore rect from
        // the maximized window, whose border offsets differ from the ordinary
        // frame, so the cached normal frame is the reliable source.
        if !window.is_fullscreen() && self.chrome.launch_maximize_attempts == 0 {
            let maximized = window.is_maximized();
            let frame = if maximized {
                self.chrome.last_normal_bounds.unwrap_or(bounds)
            } else {
                bounds
            };
            let key = (
                frame.origin.x.as_f32(),
                frame.origin.y.as_f32(),
                frame.size.width.as_f32(),
                frame.size.height.as_f32(),
                maximized,
            );
            if self.chrome.last_window_bounds != Some(key)
                && !self.chrome.guide_active
                && !guide_fixed
            {
                self.chrome.last_window_bounds = Some(key);
                if !maximized {
                    self.chrome.last_normal_bounds = Some(frame);
                }
                self.schedule_geometry_save(Self::geometry_from(frame, maximized), cx);
            }
        }

        if self.chrome.pending_window_resize {
            self.chrome.pending_window_resize = false;
            // Resizing a maximized window fights its maximized state: the
            // resize can drop it or shrink the maximized frame.
            if !window.is_fullscreen()
                && !window.is_maximized()
                && self.chrome.launch_maximize_attempts == 0
            {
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

        // Apply the guide/restore frame before the viewport fit below: the
        // image's auto-fit must see the window size it will actually open in.
        // Restoring afterwards left the first frame fitted to the guide window.
        // Optional Picview-style guide window: fixed-size and not resizable
        // while idle empty; opening an image restores the size the user had
        // before. Its size is never written to the saved geometry. With the
        // setting off the guide page simply fills the current window.
        if guide_fixed && !self.chrome.guide_active {
            self.chrome.guide_active = true;
            let available = window
                .display(cx)
                .map(|display| display.visible_bounds().size)
                .unwrap_or_else(|| window.viewport_size());
            let target = guide_window_size(available.width.as_f32(), available.height.as_f32());
            // Restore the frame the user had before the guide took over. The
            // window may already be created at the guide size, in which case
            // its current bounds are the guide window and the saved frame is
            // the only useful value left.
            let (saved_bounds, saved_maximized) = guide_restore_bounds(cx, window, target);
            self.chrome.guide_saved_bounds = Some(saved_bounds);
            self.chrome.guide_saved_maximized = saved_maximized;
            // Keep the geometry cache in sync with the healed frame: a config
            // written by an older build may hold the guide or maximized frame.
            self.chrome.last_normal_bounds = Some(saved_bounds);
            crate::ui::window::set_resizable(window, false);
            // A maximized window ignores the resize that pins the guide frame,
            // so leave the maximized state first; it is restored on open.
            crate::ui::window::set_maximized(window, false);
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
                let maximized = std::mem::take(&mut self.chrome.guide_saved_maximized);
                crate::ui::window::apply_window_frame(window, bounds, maximized);
                // The platform resize callback cannot re-enter the window while
                // this frame is being built, so pull the new viewport size in
                // here; the fit below must use the restored frame.
                window.bounds_changed(cx);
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
            // Compare mode shows the primary in a half-width pane, so its fit
            // and pan clamps use that pane area (the stored viewport size stays
            // the full window for layout panels and pointer mapping).
            let fit_area =
                self.view_area_for(settings.menu_bar_enabled, settings.hide_titlebar, window);
            let fit = viewport::fit_scale(
                fit_area.width.as_f32(),
                fit_area.height.as_f32(),
                image_width,
                image_height,
                settings.crop_mode,
                settings.past_actual_size_enabled,
                window.scale_factor(),
            );
            self.viewport.view.update_fit(fit);
            self.viewport.view.clamp_pan(
                fit_area.width.as_f32(),
                fit_area.height.as_f32(),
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
        // Compare resolves its reference first: the sidebar highlights and
        // scrolls to the targeted pane's entry, which needs this frame's index.
        self.sync_compare(window, cx);
        self.sync_culling(window, cx);
        self.sync_sidebar(&settings, window, cx);
        self.sync_gallery(window, cx);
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
        let scanning = self.session.folder_scan.is_scanning();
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
            on_network: self.session.load_on_network,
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
            // While a folder scan is running (including while a name-sorted
            // preview list is already on screen) there is no final position
            // yet; show the scan progress instead of a misleading counter.
            let position_label = if self.session.folder_scan.is_scanning() {
                let label = crate::i18n::t("Scanning...").to_string();
                match self.session.folder_scan.progress() {
                    Some((done, total)) if total > 0 => format!("{label} {done}/{total}"),
                    _ => label,
                }
            } else {
                format!("{position}/{count}")
            };
            // Files on an SMB/AFP/NFS share are easy to mistake for local ones.
            // Tag every mode that shows a file name; the Basic mode shows only
            // the app name, and local files stay untagged.
            let network_tag = if self.session.load_on_network {
                format!("[{}] ", crate::i18n::t("Network"))
            } else {
                String::new()
            };
            match settings.titlebar_mode {
                0 => crate::theme::app_title().into(),
                1 => format!("{network_tag}{name}").into(),
                2 => format!("{network_tag}{position_label} - {name}").into(),
                3 => format!(
                    "{network_tag}{position_label} - {name} - {}x{} - {} - {}",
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
    fn guide_window_keeps_its_designed_aspect_on_every_display() {
        // The designed box is never enlarged, whatever the screen.
        let wide = guide_window_size(1280., 800.);
        assert_eq!(wide.width.as_f32(), 544.);
        assert_eq!(wide.height.as_f32(), 460.);
        let big = guide_window_size(1920., 1200.);
        assert_eq!(big.width.as_f32(), 544.);
        assert_eq!(big.height.as_f32(), 460.);

        // A short display scales both axes by the same factor.
        let short = guide_window_size(1920., 400.);
        assert_eq!(short.width.as_f32(), 473.);
        assert_eq!(short.height.as_f32(), 400.);

        // A narrow display is limited by the width, keeping the height ratio.
        let narrow = guide_window_size(320., 1200.);
        assert_eq!(narrow.width.as_f32(), 320.);
        assert_eq!(narrow.height.as_f32(), 271.);

        // Neither axis may exceed the display.
        let tiny = guide_window_size(300., 200.);
        assert_eq!(tiny.width.as_f32(), 237.);
        assert_eq!(tiny.height.as_f32(), 200.);

        // A missing display size falls back to the designed box.
        let unknown = guide_window_size(f32::NAN, 0.);
        assert_eq!(unknown.width.as_f32(), 544.);
        assert_eq!(unknown.height.as_f32(), 460.);
    }

    #[test]
    fn maximized_saved_frames_are_recognized() {
        let displays = [(0., 0., 1706.67, 1018.67)];
        // Saved maximized client frame from an older build.
        assert!(looks_maximized(&(0., 22.67, 1706.67, 996.), &displays));
        // An ordinary window that merely sits on the same display.
        assert!(!looks_maximized(&(400., 200., 900., 700.), &displays));
        // Full width but short (not maximized height).
        assert!(!looks_maximized(&(0., 200., 1706.67, 600.), &displays));
    }
}
