//! The image window: qView's chrome plus the viewer core.
//!
//! Images are decoded in `image_document`, positioned by the pure `viewport`
//! math, and navigated through `folder`. Loading, resampling, playback and
//! window chrome live in the controllers declared below.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use gpui_kit::{
    App, Context, FocusHandle, Pixels, Point, Priority, RenderImage, ScrollDelta, ScrollEvent,
    SharedString, Size, Window, prelude::*, px, size,
};

use crate::frame_bridge::gpu_all;

mod actions;
mod animation;
mod auto_reload;
mod chrome;
mod compare;
mod culling;
pub(crate) use chrome::guide_window_size;
mod clipboard;
mod context_menu;
mod document_controller;
mod document_service;
mod drag_out;
mod empty_state;
mod export;
mod file_ops;
mod find;
mod folder_scan;
mod gallery;
mod input;
mod inspector;
mod loupe;
mod menu_bar;
mod navigation;
mod navigator;
mod picker;
mod playback;
mod proxy;
mod resample_controller;
mod scope;
mod session;
mod shortcut_sheet;
mod sidebar;
#[cfg(any(debug_assertions, feature = "snapshot"))]
mod test_api;
mod texture;
mod thumb_strip;
mod thumbnails;
mod toast;
mod tool_bar;
mod transform;
mod view;
mod view_sync;
mod viewport_controller;

use auto_reload::AutoReloadState;
use chrome::*;
use compare::*;
use culling::*;
use document_service::*;
use empty_state::*;
use find::*;
use gallery::*;
use inspector::*;
use loupe::*;
use navigator::*;
use picker::*;
use playback::*;
use resample_controller::*;
use session::*;
use shortcut_sheet::*;
use sidebar::*;
use texture::*;
use thumb_strip::*;
use thumbnails::*;
use toast::*;
use view_sync::*;
use viewport_controller::*;

use crate::thumbnail_cache::ThumbOwner;

use crate::{
    app_state::{self, AppState, CommandState},
    folder::Folder,
    image_document::{ColorSpaceMode, ImageDocument},
    settings::Settings,
    ui::{menu::MenuEntry, numeric::NumericEdit},
    viewport,
};

/// A slideshow interval only starts once the current image is on screen, so a
/// slow decode never advances the folder twice. This caps the wait so one
/// unreadable file cannot park the slideshow forever.
const SLIDESHOW_LOAD_WAIT_MS: u32 = 20_000;
/// How often the slideshow re-checks whether the image finished loading.
const SLIDESHOW_LOAD_POLL_MS: u32 = 25;
/// If decoding takes longer than the slideshow interval, the frame still gets
/// this much screen time before the next step instead of flashing past.
const MIN_SLIDE_DISPLAY_MS: u64 = 250;
/// How often a hidden (minimized, covered, other Space, sleeping display)
/// window's animation / slideshow task checks whether it is presented again.
const BACKGROUND_POLL_MS: u64 = 250;
/// Gap between the quick bar and the navigator thumbnail above it.
const NAV_BAR_GAP: f32 = 8.0;

/// Space along the window edges taken by overlays. The quick bar centres
/// inside the remaining image area and the navigator clears the bar, so a
/// narrow window no longer stacks them on top of each other.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct OverlayInsets {
    pub left: f32,
    pub right: f32,
    pub bottom: f32,
}

impl OverlayInsets {
    pub(super) fn for_window(
        sidebar_visible: bool,
        inspector_width: f32,
        quick_bar_visible: bool,
    ) -> Self {
        Self {
            left: if sidebar_visible { SIDEBAR_WIDTH } else { 0.0 },
            right: inspector_width,
            bottom: if quick_bar_visible {
                tool_bar::BAR_MARGIN + tool_bar::BAR_HEIGHT + NAV_BAR_GAP
            } else {
                0.0
            },
        }
    }
}

/// Cache key for the display-sized texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ResampleKey {
    frame: usize,
    width: u32,
    height: u32,
    smooth: bool,
}

#[derive(Clone)]
struct ContextMenuState {
    position: Point<Pixels>,
    open_submenu: Option<usize>,
    /// Keyboard-highlighted row of the active panel (the open submenu when
    /// there is one, the root otherwise). Cleared when the mouse takes over.
    highlight: Option<usize>,
    /// Built when the menu opened and reused while it stays open: rebuilding
    /// per frame enumerated Open With applications and formatted every
    /// shortcut hint. Invalidated by [`ContextMenuState::stale`] triggers.
    entries: Rc<Vec<MenuEntry>>,
    built_for: CommandState,
    language: String,
    /// True for the ⌘-click title bar path menu; its entries are rebuilt from
    /// the path action list instead of the full viewer menu.
    path_menu: bool,
}

impl ContextMenuState {
    /// Whether the built entries no longer match the app state: the menu is
    /// rebuilt only then, not on every frame while it is open.
    fn stale(&self, commands: &CommandState, language: &str) -> bool {
        &self.built_for != commands || self.language != language
    }
}

/// Everything a background folder scan depends on. While this stays equal,
/// repeats of the same scan are coalesced.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FolderScanKey {
    dir: PathBuf,
    sort_mode: i32,
    sort_descending: bool,
    skip_hidden: bool,
    mime_detection: bool,
}

impl FolderScanKey {
    fn new(path: &Path, settings: &Settings) -> Self {
        Self {
            dir: Folder::directory_for(path),
            sort_mode: settings.sort_mode,
            sort_descending: settings.sort_descending,
            skip_hidden: settings.skip_hidden,
            mime_detection: settings.allow_mime_content_detection,
        }
    }
}

/// The handful of settings a frame needs, copied by value so rendering does
/// not clone the whole `Settings` (including its strings) every frame.
#[derive(Clone, Copy)]
struct RenderSettings {
    hide_titlebar: bool,
    force_dark_mode: bool,
    fullscreen_details: bool,
    menu_bar_enabled: bool,
    guide_fixed_size_enabled: bool,
    navigator_enabled: bool,
    quick_bar_enabled: bool,
    sidebar_enabled: bool,
    titlebar_mode: i32,
    titlebar_glass_alpha: u32,
    background: u32,
    crop_mode: i32,
    past_actual_size_enabled: bool,
    min_window_resized_percentage: i32,
    max_window_resized_percentage: i32,
}

impl RenderSettings {
    fn from_settings(settings: &Settings) -> Self {
        Self {
            hide_titlebar: settings.hide_titlebar,
            force_dark_mode: settings.force_dark_mode,
            fullscreen_details: settings.fullscreen_details,
            menu_bar_enabled: settings.menu_bar_enabled,
            guide_fixed_size_enabled: settings.guide_fixed_size_enabled,
            navigator_enabled: settings.navigator_enabled,
            quick_bar_enabled: settings.quick_bar_enabled,
            sidebar_enabled: settings.sidebar_enabled,
            titlebar_mode: settings.titlebar_mode,
            titlebar_glass_alpha: settings.titlebar_glass_alpha(),
            background: settings.background_rgb(),
            crop_mode: settings.crop_mode,
            past_actual_size_enabled: settings.past_actual_size_enabled,
            min_window_resized_percentage: settings.min_window_resized_percentage,
            max_window_resized_percentage: settings.max_window_resized_percentage,
        }
    }
}

/// The settings that input handlers consult, copied by value.
///
/// Mouse-move and scroll callbacks run at device rate; cloning `Settings` there
/// allocated two strings per event just to read one or two numbers. Same rule
/// as [`RenderSettings`], for the other half of the frame.
#[derive(Clone, Copy)]
struct InputSettings {
    menu_bar_enabled: bool,
    hide_titlebar: bool,
    scroll_zoom: i32,
    fractional_zoom: bool,
    cursor_zoom: bool,
    scale_factor: i32,
}

impl InputSettings {
    fn from_settings(settings: &Settings) -> Self {
        Self {
            menu_bar_enabled: settings.menu_bar_enabled,
            hide_titlebar: settings.hide_titlebar,
            scroll_zoom: settings.scroll_zoom,
            fractional_zoom: settings.fractional_zoom,
            cursor_zoom: settings.cursor_zoom,
            scale_factor: settings.scale_factor,
        }
    }
}

/// Inputs that affect the titlebar text. Compared every frame so the window
/// title (an OS call, plus formatting for the verbose modes) is only rebuilt
/// when something actually changed.
#[derive(Clone, PartialEq, Eq)]
struct WindowTitleKey {
    has_image: bool,
    titlebar_mode: i32,
    name: SharedString,
    position: usize,
    count: usize,
    scanning: bool,
    scan_progress: Option<(usize, usize)>,
    width: u32,
    height: u32,
    size_bytes: u64,
    on_network: bool,
}

#[derive(Clone)]
struct DeletedFile {
    trash_path: PathBuf,
    original_path: PathBuf,
    /// Whether the delete targeted the viewer's current file. Background
    /// deletes (a gallery tile that was not the current image) left the
    /// viewer where it was, so undo must restore them in place too instead of
    /// navigating the viewer to the restored file.
    was_current: bool,
}

#[derive(Clone, Copy)]
struct DragState {
    last: Point<Pixels>,
}

/// qView uses a 256000 KiB QCache limit in Adjacent mode and 2048000 KiB in
/// Extended mode. Keep the same decoded-image budget here.
const PRELOAD_ADJACENT_BUDGET: u64 = 256_000 * 1024;
const PRELOAD_EXTENDED_BUDGET: u64 = 2_048_000 * 1024;

/// Per-window render timing, printed once a second while debug logging is on.
///
/// Decode, probe and resample log their own durations; a slow frame is the one
/// cost that shows up as lag instead of as a slow operation. Kept per window so
/// a busy slideshow cannot hide behind an idle window's numbers.
#[derive(Default)]
struct FrameTimings {
    frames: u32,
    total: std::time::Duration,
    worst: std::time::Duration,
    /// Time spent in `sync_window_state` and in the panel builders (sidebar,
    /// inspector, quick bar) during the current one-second sample.
    sync_total: std::time::Duration,
    panels_total: std::time::Duration,
    /// Panel time accumulated by `render_root` for the frame being built;
    /// folded into `panels_total` when the frame is recorded.
    panels_pending: std::time::Duration,
    /// Start of the current one-second sample.
    since: Option<std::time::Instant>,
    last_frame: Option<std::time::Instant>,
}

impl FrameTimings {
    fn record(
        &mut self,
        elapsed: std::time::Duration,
        sync: std::time::Duration,
        panels: std::time::Duration,
        now: std::time::Instant,
    ) {
        // A gap longer than a second means the window simply was not repainting;
        // keeping that time in the sample would report a frame rate that has
        // nothing to do with drawing cost.
        if let Some(last) = self.last_frame
            && now.duration_since(last) > std::time::Duration::from_secs(1)
        {
            self.reset_sample(now);
        }
        let since = *self.since.get_or_insert(now);
        self.frames = self.frames.saturating_add(1);
        self.total += elapsed;
        self.worst = self.worst.max(elapsed);
        self.sync_total += sync;
        self.panels_total += panels;
        self.last_frame = Some(now);
        let window = now.duration_since(since);
        if window < std::time::Duration::from_secs(1) || self.frames == 0 {
            return;
        }
        let frames = f64::from(self.frames);
        crate::log_debug!(
            "render: {:.0} frame/s, avg {:.2} ms (sync {:.2}, panels {:.2}), worst {:.2} ms",
            frames / window.as_secs_f64(),
            self.total.as_secs_f64() * 1000.0 / frames,
            self.sync_total.as_secs_f64() * 1000.0 / frames,
            self.panels_total.as_secs_f64() * 1000.0 / frames,
            self.worst.as_secs_f64() * 1000.0,
        );
        self.reset_sample(now);
    }

    fn reset_sample(&mut self, now: std::time::Instant) {
        self.frames = 0;
        self.total = std::time::Duration::ZERO;
        self.worst = std::time::Duration::ZERO;
        self.sync_total = std::time::Duration::ZERO;
        self.panels_total = std::time::Duration::ZERO;
        self.panels_pending = std::time::Duration::ZERO;
        self.since = Some(now);
    }
}

/// Debug counters for side effects triggered by the render/sync path.
///
/// A steady repaint must only build elements: UI tests snapshot these counts
/// across frames and assert they do not move. Legit triggers (zoom changes,
/// slideshow steps, new visible thumbnail ranges, a 2 s revalidation tick)
/// are allowed to bump them.
#[cfg(debug_assertions)]
#[derive(Default)]
pub(super) struct RenderEffectCounters {
    pub(super) proxy_tasks: u64,
    pub(super) navigator_tasks: u64,
    pub(super) thumb_batches: u64,
    pub(super) texture_releases: u64,
}

/// Public snapshot of the render side-effect counters, for UI tests.
#[cfg(debug_assertions)]
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderSideEffects {
    pub resample_tasks: u64,
    pub resample_debounces: u64,
    pub proxy_tasks: u64,
    pub navigator_tasks: u64,
    pub thumb_batches: u64,
    pub texture_releases: u64,
}

pub struct MainWindow {
    focus_handle: FocusHandle,
    context_menu: Option<ContextMenuState>,
    color_mode: ColorSpaceMode,
    /// Menu/command enablement snapshot derived from this window.
    commands: CommandState,
    session: DocumentSession,
    service: DocumentService,
    viewport: ViewportController,
    /// Cross-window view sync bookkeeping (View → Sync View).
    view_sync: ViewSyncState,
    /// Transient bottom-of-window message (e.g. Sync View with one window).
    toast: ToastState,
    /// Editing buffer for the quick bar's zoom percentage.
    zoom_edit: NumericEdit,
    /// File finder overlay (⌘F) state.
    find: Finder,
    /// Read-only shortcut reference overlay (?) state.
    shortcut_sheet: ShortcutSheet,
    /// Last pointer position in viewer-local logical pixels, shared by the
    /// overlays that follow it (loupe lens, color picker chip).
    viewer_pointer: Option<(f32, f32)>,
    /// Cursor-following magnifier (View → Loupe / `l`).
    loupe: LoupeState,
    /// Color picker readout (View → Color Picker / `e`).
    picker: PickerState,
    /// Selection review mode (View → Culling / `s`).
    culling: CullingController,
    resample: ResampleController,
    navigator: NavigatorController,
    empty_state: EmptyStateController,
    sidebar: SidebarController,
    gallery: GalleryController,
    compare: CompareController,
    inspector: Inspector,
    playback: SlideshowController,
    auto_reload: AutoReloadState,
    /// Per-window "keep above other windows" state; session-only, the native
    /// window level is applied on toggle.
    always_on_top: bool,
    chrome: WindowChrome,
    frame_timings: FrameTimings,
    #[cfg(debug_assertions)]
    render_effects: RenderEffectCounters,
}

impl MainWindow {
    /// Seed the cached ordinary frame and the launch-maximize request from the
    /// saved geometry. A geometry that looks like the old maximized frame is
    /// healed the same way the guide path heals it, so a direct file launch
    /// also comes back maximized instead of as a work-area-sized window.
    fn seed_saved_window_state(chrome: &mut WindowChrome, cx: &Context<Self>, has_file: bool) {
        let state = app_state::state(cx);
        let Some(geometry) = state.prefs.window_geometry.as_ref() else {
            return;
        };
        let saved = gpui_kit::Bounds::new(
            gpui_kit::point(gpui_kit::px(geometry.x), gpui_kit::px(geometry.y)),
            gpui_kit::size(gpui_kit::px(geometry.width), gpui_kit::px(geometry.height)),
        );
        let healed = !geometry.maximized
            && looks_maximized(
                &(geometry.x, geometry.y, geometry.width, geometry.height),
                &visible_frames(cx),
            );
        chrome.last_normal_bounds = Some(if healed {
            default_frame_at((geometry.x, geometry.y))
        } else {
            saved
        });
        let guide_will_show = !has_file && state.settings().guide_fixed_size_enabled;
        chrome.launch_maximize_attempts = if (geometry.maximized || healed) && !guide_will_show {
            8
        } else {
            0
        };
    }

    pub fn new(cx: &mut Context<Self>) -> Self {
        let documents = app_state::state(cx).services.documents.clone();
        let thumbnails = app_state::state(cx).services.thumbnails.clone();
        let owner = cx.entity().entity_id().as_u64();
        let sidebar_owner = ThumbOwner::sidebar(owner);
        let gallery_owner = ThumbOwner::gallery(owner);
        let culling_owner = ThumbOwner::culling(owner);
        let guide_owner = ThumbOwner::guide(owner);
        #[cfg(debug_assertions)]
        spawn_frame_report(cx);
        let mut chrome = WindowChrome::default();
        Self::seed_saved_window_state(&mut chrome, cx, false);
        let (auto_reload, mut reload_events) =
            AutoReloadState::start(!cx.background_executor().is_test());
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(action) = reload_events.next().await {
                if this
                    .update(cx, |main, cx| main.handle_auto_reload_action(action, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            focus_handle: cx.focus_handle(),
            context_menu: None,
            color_mode: color_mode(cx),
            commands: CommandState::default(),
            session: DocumentSession::default(),
            service: DocumentService::new(documents, owner),
            viewport: ViewportController::default(),
            view_sync: ViewSyncState::default(),
            toast: ToastState::default(),
            zoom_edit: NumericEdit::new(cx),
            find: Finder::new(cx),
            shortcut_sheet: ShortcutSheet::default(),
            viewer_pointer: None,
            loupe: LoupeState::default(),
            picker: PickerState::default(),
            culling: CullingController::new(thumbnails.clone(), culling_owner),
            resample: ResampleController::default(),
            navigator: NavigatorController::default(),
            empty_state: EmptyStateController::new(thumbnails.clone(), guide_owner),
            sidebar: SidebarController::new(thumbnails.clone(), sidebar_owner),
            gallery: GalleryController::new(thumbnails, gallery_owner),
            compare: CompareController::default(),
            inspector: Inspector::default(),
            playback: SlideshowController::default(),
            auto_reload,
            always_on_top: false,
            chrome,
            frame_timings: FrameTimings::default(),
            #[cfg(debug_assertions)]
            render_effects: RenderEffectCounters::default(),
        }
    }

    pub fn with_image(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut window = Self::new(cx);
        window.chrome.launched_with_image = true;
        // A file is open, so the fixed-size guide does not apply: a maximized
        // (or healed maximized) saved window launches maximized.
        Self::seed_saved_window_state(&mut window.chrome, cx, true);
        if path.is_dir() {
            // A directory argument means "open its first image". Scan off the
            // UI thread: large and network folders would otherwise freeze
            // window creation. The folder scan in `open_path` then fills in
            // navigation around the chosen file.
            let settings = app_state::state(cx).settings().clone();
            cx.spawn(async move |this, cx| {
                let first = cx
                    .background_executor()
                    .spawn(async move {
                        Folder::scan_directory(&path, &settings)
                            .and_then(|folder| folder.entries().first().cloned())
                    })
                    .await;
                this.update(cx, |this, cx| {
                    if let Some(first) = first {
                        this.open_path(first, true, cx);
                    }
                })
                .ok();
            })
            .detach();
        } else {
            // Decode in the background so the window appears immediately; the
            // viewer shows its loading state until the first frame is installed.
            window.open_path(path, true, cx);
        }
        window
    }

    /// Snapshot-only helper: zoom around the viewport centre for a visual
    /// regression capture.
    #[cfg(feature = "snapshot")]
    pub fn preview_zoom(&mut self, factor: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.chrome.menu_bar = None;
        let Some(document) = &self.session.document else {
            return;
        };
        let width = document.meta.width as f32;
        let height = document.meta.height as f32;
        let settings = app_state::state(cx).settings().clone();
        let Some(fit) = self.fit_scale(&settings, window) else {
            return;
        };
        let viewport = viewer_size(settings.menu_bar_enabled, settings.hide_titlebar, window);
        let ratio = window.scale_factor();
        self.viewport.cancel_motion();
        self.viewport.view.zoom_to(
            fit * factor,
            None,
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            width,
            height,
            viewport::min_scale(ratio),
            viewport::max_scale(ratio, fit, settings.scaling_two_enabled),
        );
        cx.notify();
    }

    fn desired_window_size(
        &self,
        settings: &RenderSettings,
        pixel_ratio: f32,
        screen_size: Size<Pixels>,
        available_size: Size<Pixels>,
        frame_inset: Size<Pixels>,
        title_bar_height: f32,
    ) -> Option<Size<Pixels>> {
        let document = self.session.document.as_ref()?;
        if document.meta.width == 0 || document.meta.height == 0 {
            return None;
        }
        let ratio = pixel_ratio.max(0.1);
        let (width, height) = viewport::window_size_for_image(viewport::WindowSizeInput {
            image_width: document.meta.width as f32 / ratio,
            image_height: document.meta.height as f32 / ratio,
            screen_width: screen_size.width.as_f32(),
            screen_height: screen_size.height.as_f32(),
            available_width: available_size.width.as_f32(),
            available_height: available_size.height.as_f32(),
            frame_width: frame_inset.width.as_f32(),
            frame_height: frame_inset.height.as_f32(),
            menu_height: menu_bar::inset(settings.menu_bar_enabled) + title_bar_height,
            min_percentage: settings.min_window_resized_percentage.clamp(1, 100) as f32 / 100.0,
            max_percentage: settings.max_window_resized_percentage.clamp(1, 100) as f32 / 100.0,
        });
        Some(size(px(width), px(height)))
    }

    pub(crate) fn trim_cache(&mut self) {
        self.service.trim_cache();
    }

    fn schedule_preload(&mut self, cx: &mut Context<Self>) {
        // Never preload while the user is waiting for an image: both decoded
        // bitmaps would be resident at once, and on a slow share the next
        // file's transfer competes with the one being opened. `install_document`
        // schedules the preload as soon as the foreground load finishes.
        if self.session.is_loading() {
            return;
        }
        let settings = app_state::state(cx).settings().clone();
        let mode = color_mode(cx);
        // A slideshow only moves one way; preloading the opposite side would
        // re-decode the image just left. Manual browsing keeps both directions.
        let slideshow_direction = self
            .playback
            .active
            .then_some(if settings.slideshow_reversed { -1 } else { 1 });
        self.service.schedule_preload(
            self.session.folder.as_ref(),
            &settings,
            self.session.rotation,
            mode,
            self.session.file_path_owned(),
            slideshow_direction,
            cx,
        );
    }

    fn handle_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.document.is_none() || self.context_menu.is_some() {
            return;
        }
        self.interrupt_view_motion(cx);
        let input = InputSettings::from_settings(app_state::state(cx).settings());
        // qView: Zoom mode always zooms; Scroll mode always pans; Auto pans
        // for touchpads (pixel deltas) and zooms for mouse wheels. Ctrl/⌘
        // temporarily flips the behaviour.
        let mut dont_zoom = match input.scroll_zoom {
            2 => true,
            1 => matches!(event.delta, ScrollDelta::Pixels(_)),
            _ => false,
        };
        if event.modifiers.control || event.modifiers.platform {
            dont_zoom = !dont_zoom;
        }

        if dont_zoom {
            let (mut dx, mut dy) = scroll_pixels(event.delta);
            if event.modifiers.shift {
                std::mem::swap(&mut dx, &mut dy);
            }
            let Some(document) = &self.session.document else {
                return;
            };
            let width = document.meta.width as f32;
            let height = document.meta.height as f32;
            let viewport = self.view_area_size(app_state::state(cx).settings(), window);
            self.viewport.view.pan_by(
                dx,
                dy,
                viewport.width.as_f32(),
                viewport.height.as_f32(),
                width,
                height,
            );
        } else {
            let (_, dy) = scroll_pixels(event.delta);
            if dy.abs() < 0.01 {
                return;
            }
            let step = input.scale_factor.max(1) as f32 / 100.0;
            let factor = if input.fractional_zoom || matches!(event.delta, ScrollDelta::Pixels(_)) {
                let notches = match event.delta {
                    ScrollDelta::Lines(delta) => delta.y,
                    ScrollDelta::Pixels(delta) => delta.y.as_f32() / 40.0,
                };
                (1.0 + step).powf(notches)
            } else if dy > 0.0 {
                1.0 + step
            } else {
                1.0 / (1.0 + step)
            };
            let target = self.viewport.view.scale * factor;
            let anchor = input.cursor_zoom.then(|| {
                let inset = viewer_inset(window, input.menu_bar_enabled, input.hide_titlebar);
                let full_width = viewer_size(input.menu_bar_enabled, input.hide_titlebar, window)
                    .width
                    .as_f32();
                let pointer_x = event.position.x.as_f32();
                let x = if self.culling.active {
                    pointer_x.clamp(0.0, (full_width - culling::CULLING_DOCK_WIDTH).max(0.0))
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
            self.zoom_to_scale(target, anchor, window, cx);
        }
        cx.notify();
    }

    fn command_state(&self, cx: &gpui_kit::App) -> CommandState {
        CommandState {
            has_image: self.session.origin.is_some(),
            has_file: self.session.file_path().is_some(),
            has_folder: self
                .session
                .folder
                .as_ref()
                .map(|folder| !folder.is_empty())
                .unwrap_or(false),
            has_animation: self
                .session
                .document
                .as_ref()
                .map(|document| document.is_animated())
                .unwrap_or(false),
            animation_paused: self.playback.animation_paused,
            has_undo: !self.session.deleted_files.is_empty(),
            fullscreen: self.commands.fullscreen,
            active_slideshow: self.playback.active,
            always_on_top: self.always_on_top,
            gallery_active: self.gallery.active,
            compare_active: self.compare.active,
            compare_available: self.compare_available(),
            loupe_active: self.loupe.active,
            picker_active: self.picker.active,
            culling_active: self.culling.active,
            culling_available: self.culling_available(),
            crop_active: app_state::state(cx).ui.crop_active,
            crop_review: app_state::state(cx).ui.crop_review,
            dialog_active: !app_state::state(cx).ui.blocking_dialogs.is_empty(),
            active_image_path: self.path_action_target(),
        }
    }

    /// Keep the global (active-window) command snapshot in sync.
    pub(crate) fn publish_menu_state(&mut self, cx: &mut Context<Self>) {
        let entity = cx.entity();
        let entity_id = entity.entity_id();
        let desired = self.command_state(cx);
        let (active, active_id) = {
            let state = cx.global::<AppState>();
            (
                state.windows.active_main.is_none()
                    || state
                        .windows
                        .active_main
                        .as_ref()
                        .map(|view| view.entity_id() == entity_id)
                        .unwrap_or(false),
                state
                    .windows
                    .active_main
                    .as_ref()
                    .map(|view| view.entity_id()),
            )
        };
        // Keep the Window menu list in sync even for background windows.
        {
            let title = self.session.title_text.to_string();
            let state = cx.global_mut::<AppState>();
            if state.windows.window_titles.get(&entity_id) != Some(&title) {
                state.windows.window_titles.insert(entity_id, title);
            }
        }
        self.commands = desired.clone();
        if !active {
            return;
        }
        let current = cx.global::<AppState>().ui.commands.clone();
        if active_id == Some(entity_id) && current == desired {
            return;
        }
        {
            let state = cx.global_mut::<AppState>();
            state.windows.active_main = Some(entity);
            state.ui.commands = desired.clone();
        }
        // A slideshow advances the image every tick. Rebuilding the native menu
        // closes whatever menu the user has open, so while playback is running
        // only rebuild when the menu structure (not the image) changes.
        if active_id == Some(entity_id)
            && desired.active_slideshow
            && current.stable_menu_eq(&desired)
        {
            return;
        }
        crate::app_menu::install(cx);
    }

    fn record_current_recent(&mut self, cx: &mut Context<Self>) {
        if !self.session.record_recents {
            return;
        }
        let Some(path) = self.session.file_path_owned() else {
            return;
        };
        let settings = app_state::state(cx).settings();
        let save_recents = settings.save_recents;
        let system_recents = settings.system_recents;
        if !save_recents {
            return;
        }
        let display = path.display().to_string();
        cx.global_mut::<AppState>().prefs.add_recent(&display);
        if system_recents {
            crate::platform::current().note_recent_document(&path);
        }
        self.schedule_persist_save(cx);
    }

    /// Queue one settings write after 500 ms of quiet.
    ///
    /// Recents and window geometry share this debounce: both are `Preferences`
    /// fields, and the background writer already coalesces snapshots across
    /// windows.
    fn schedule_persist_save(&mut self, cx: &mut Context<Self>) {
        self.session.persist.dirty = true;
        self.session.persist.version = self.session.persist.version.wrapping_add(1);
        let mut version = self.session.persist.version;
        if self.session.persist.task.is_some() {
            return;
        }
        self.session.persist.task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let next = this.update(cx, |this, cx| {
                    if this.session.persist.version != version {
                        return Some(this.session.persist.version);
                    }
                    this.session.persist.task = None;
                    if !this.session.persist.dirty {
                        return None;
                    }
                    this.session.persist.dirty = false;
                    let geometry = this.chrome.pending_geometry.take();
                    let state = cx.global_mut::<AppState>();
                    if let Some(geometry) = geometry
                        && state.prefs.window_geometry.as_ref() != Some(&geometry)
                    {
                        state.prefs.window_geometry = Some(geometry);
                    }
                    state.save();
                    None
                });
                match next {
                    Ok(Some(newer)) => version = newer,
                    _ => break,
                }
            }
        }));
    }

    fn schedule_geometry_save(
        &mut self,
        geometry: crate::settings::WindowGeometry,
        cx: &mut Context<Self>,
    ) {
        self.chrome.pending_geometry = Some(geometry);
        self.schedule_persist_save(cx);
    }

    fn geometry_from(
        bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
        maximized: bool,
    ) -> crate::settings::WindowGeometry {
        crate::settings::WindowGeometry {
            x: bounds.origin.x.as_f32(),
            y: bounds.origin.y.as_f32(),
            width: bounds.size.width.as_f32(),
            height: bounds.size.height.as_f32(),
            maximized,
        }
    }

    pub fn open_dropped_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.stop_slideshow(cx);
        let settings = app_state::state(cx).settings().clone();
        // Dropping a folder means "open its first image"; scanning it on the UI
        // thread would freeze the window for large/network folders.
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::Low, async move {
                paths
                    .into_iter()
                    .filter_map(|path| {
                        if path.is_dir() {
                            Folder::scan_directory(&path, &settings)
                                .and_then(|folder| folder.entries().first().cloned())
                        } else {
                            Some(path)
                        }
                    })
                    .collect::<Vec<PathBuf>>()
            });
        cx.spawn(async move |this, cx| {
            let resolved = task.await;
            this.update(cx, |this, cx| {
                let mut paths = resolved.into_iter();
                if let Some(first) = paths.next() {
                    this.open_path(first, true, cx);
                }
                for path in paths {
                    crate::windows::open_main_window(cx, Some(path));
                }
            })
            .ok();
        })
        .detach();
    }

    fn open_url_dialog(&mut self, cx: &mut Context<Self>) {
        crate::windows::open_open_url_window(cx);
    }

    pub fn image_path_ref(&self) -> Option<&std::path::Path> {
        self.session.file_path()
    }

    pub fn has_image(&self) -> bool {
        self.session.origin.is_some()
    }

    /// Whether the window is currently in the fixed-size guide state. The
    /// guide frame must not be written to the saved geometry.
    pub fn is_guide_active(&self) -> bool {
        self.chrome.guide_active
    }

    /// The last ordinary (non-maximized) frame, used when quitting from a
    /// maximized window to keep the restore frame.
    pub(crate) fn normal_window_bounds(&self) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
        self.chrome.last_normal_bounds
    }

    /// Whether the current image is backed by a real file (path actions work).
    pub fn has_file(&self) -> bool {
        self.session.file_path().is_some()
    }

    fn toggle_full_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fullscreen = !window.is_fullscreen();
        window.toggle_fullscreen();
        self.commands.fullscreen = fullscreen;
        self.publish_menu_state(cx);
        cx.notify();
    }
}

impl gpui_kit::Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let released = flush_atlas_releases(window, cx);
        #[cfg(debug_assertions)]
        {
            self.render_effects.texture_releases += released as u64;
        }
        #[cfg(not(debug_assertions))]
        let _ = released;
        // Only pay for the clock reads when the numbers will actually be printed.
        let started =
            crate::logging::enabled(crate::logging::Level::Debug).then(std::time::Instant::now);
        let (settings, fullscreen) = self.sync_window_state(window, cx);
        let sync = started
            .as_ref()
            .map(std::time::Instant::elapsed)
            .unwrap_or_default();
        let root = self.render_root(settings, fullscreen, window, cx);
        if let Some(started) = started {
            let total = started.elapsed();
            let panels = std::mem::take(&mut self.frame_timings.panels_pending);
            self.frame_timings
                .record(total, sync, panels, std::time::Instant::now());
        }
        root
    }
}

fn self_focus(window: &mut Window, this: &MainWindow, cx: &mut Context<MainWindow>) {
    if !this.focus_handle.is_focused(window) {
        window.focus(&this.focus_handle, cx);
    }
}

/// The rectangle the image is laid out in: the window minus the in-window menu
/// bar. qView's viewer widget sits below its `QMenuBar`, so every fit, pan and
/// zoom calculation has to use that same area or the image drifts by the bar's
/// height.
fn viewer_size(menu_bar_enabled: bool, hide_titlebar: bool, window: &Window) -> Size<Pixels> {
    let viewport = window.viewport_size();
    let inset = px(viewer_inset(window, menu_bar_enabled, hide_titlebar));
    if viewport.height.as_f32() <= inset.as_f32() {
        return viewport;
    }
    size(viewport.width, viewport.height - inset)
}

/// Vertical space between the window top and the viewer area (title bar when
/// drawn in flow, plus the menu bar).
fn viewer_inset(window: &Window, menu_bar_enabled: bool, hide_titlebar: bool) -> f32 {
    // In glass mode the image runs full-bleed under the floating bar so its
    // colours show through the tint.
    let bar_inset = if crate::ui::title_bar::glass_enabled(window, hide_titlebar) {
        0.
    } else {
        crate::ui::title_bar::main_inset(window, hide_titlebar)
    };
    menu_bar::inset(menu_bar_enabled) + bar_inset
}

/// Convert a window-relative pointer position into viewer coordinates.
fn viewer_anchor(x: f32, y: f32, inset: f32) -> (f32, f32) {
    (x, y - inset)
}

/// Current color conversion mode from the settings.
fn color_mode(cx: &Context<MainWindow>) -> crate::image_document::ColorSpaceMode {
    crate::image_document::ColorSpaceMode::from_setting(
        app_state::state(cx).settings().color_space_conversion,
    )
}

fn scroll_pixels(delta: ScrollDelta) -> (f32, f32) {
    match delta {
        ScrollDelta::Pixels(delta) => (delta.x.as_f32(), delta.y.as_f32()),
        ScrollDelta::Lines(delta) => (delta.x * 40.0, delta.y * 40.0),
    }
}

/// Return a document's installed textures to the sprite atlas.
pub(super) fn release_document_images(document: &ImageDocument, cx: &mut Context<MainWindow>) {
    release_images(gpu_all(document.render_images()), cx);
}

/// Release GPUI sprite-atlas entries for textures this window no longer draws.
///
/// `img()` uploads every `RenderImage` into the window's sprite atlas and
/// keeps it there until `drop_image` is called; dropping the `Arc` only frees
/// the CPU buffer. Without this, the GPU footprint grew by roughly one full
/// image for every file the user navigated away from, and by one display-sized
/// texture for every zoom step or animation frame.
pub(super) fn release_images(images: Vec<Arc<RenderImage>>, cx: &mut Context<MainWindow>) {
    if images.is_empty() {
        return;
    }
    crate::log_debug!(
        "releasing {} texture(s) back to the sprite atlas",
        images.len()
    );
    schedule_heap_release(cx);
    // `App::drop_image(image, None)` only walks `App.windows`, and the window
    // is leased out for the whole update that queues this release — the entry
    // was never removed, so every navigated frame kept a full-resolution
    // texture in the sprite atlas (152 MB per 45-megapixel photo, visible as a
    // steadily growing anonymous mapping). The removal moves to `render`,
    // where `&mut Window` is in hand.
    queue_atlas_releases(images);
    cx.notify();
}

thread_local! {
    /// Images whose atlas entries a `render` must still remove. Main-thread
    /// only; the queue exists because the release sites never hold a window.
    static PENDING_ATLAS_RELEASES: std::cell::RefCell<Vec<Arc<RenderImage>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn queue_atlas_releases(images: Vec<Arc<RenderImage>>) {
    PENDING_ATLAS_RELEASES.with(|pending| pending.borrow_mut().extend(images));
}

/// Remove queued atlas entries from every window and hand their pages back.
///
/// Runs at the top of `render`, before this frame paints: any image still on
/// screen is re-uploaded from its (much smaller) display texture instead of
/// staying resident at full resolution.
///
/// The queue is process-wide but the release sites cannot name a window, so
/// an entry may belong to another window than the one rendering now. `App::
/// drop_image` sweeps the rest; the current window has to be handled through
/// the `&mut Window` in hand because it is leased out of `App::windows` for
/// the whole update.
fn flush_atlas_releases(window: &mut Window, cx: &mut App) -> usize {
    let images = PENDING_ATLAS_RELEASES.with(|pending| std::mem::take(&mut *pending.borrow_mut()));
    let released = images.len();
    for image in images {
        // Current window first; removing an absent key is a no-op.
        _ = window.drop_image(image.clone());
        // Every other window. Without this the entry of a window that is not
        // rendering right now would never be removed and its texture would
        // stay in that atlas for the life of the process.
        cx.drop_image(image.clone(), None);
        // Only now that every atlas handle is gone can the last one be
        // detected and the CPU pixels handed back.
        crate::frame_bridge::discard_pages_if_last(&image);
    }
    released
}

/// One heap release may already be queued; a burst of releases must not pile up
/// trims (`malloc_trim` walks every arena).
static HEAP_RELEASE_PENDING: AtomicBool = AtomicBool::new(false);

/// Return freed heap to the OS once a burst of large buffers has settled.
///
/// The atlas and the rasterizer drop their own copies a frame or two later, and
/// glibc only hands back pages that are already free when it trims, so this
/// waits instead of trimming inside the release itself. macOS and Windows
/// return those pages on their own; there `release_free_heap` is a no-op.
fn schedule_heap_release(cx: &mut Context<MainWindow>) {
    if HEAP_RELEASE_PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    cx.spawn(async move |_, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(600))
            .await;
        HEAP_RELEASE_PENDING.store(false, Ordering::Release);
        let platform = crate::platform::current();
        // RSS is a syscall on macOS and a kernel query on Windows; only pay for
        // it when the numbers will be printed, matching the render timing hook.
        let trace = crate::logging::enabled(crate::logging::Level::Debug);
        let before = trace.then(|| platform.process_resident_bytes()).flatten();
        platform.release_free_heap();
        let after = trace.then(|| platform.process_resident_bytes()).flatten();
        if let (Some(before), Some(after)) = (before, after) {
            crate::log_debug!(
                "heap release: RSS {:.1} -> {:.1} MiB",
                before as f64 / 1_048_576.0,
                after as f64 / 1_048_576.0
            );
        }
    })
    .detach();
}

/// Print the live-frame ledger once a second, from the UI thread.
///
/// A frame the viewer released but something else still holds is the one case
/// RSS growth cannot be explained from the cache numbers, so the ledger runs on
/// its own clock instead of on load/unload events. Debug builds only: a release
/// build has no ledger, and this task is never spawned.
#[cfg(debug_assertions)]
fn spawn_frame_report(cx: &mut Context<MainWindow>) {
    /// One main window per process in practice; the guard keeps a reopened
    /// window from starting a second ticker.
    static RUNNING: AtomicBool = AtomicBool::new(false);
    // The ledger is a diagnostic, not default output: a debug build left at the
    // default `warn` level must stay quiet.
    if !crate::logging::enabled(crate::logging::Level::Debug)
        || RUNNING.swap(true, Ordering::AcqRel)
    {
        return;
    }
    cx.spawn(async move |_, cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            // Runs on the foreground executor, i.e. the UI thread; the task is
            // dropped with it when the app shuts down.
            crate::frame_bridge::log_live_images();
        }
    })
    .detach();
}

fn perceived_brightness(color: u32) -> f32 {
    let r = ((color >> 16) & 0xFF) as f32;
    let g = ((color >> 8) & 0xFF) as f32;
    let b = (color & 0xFF) as f32;
    (r * 0.299 + g * 0.587 + b * 0.114) / 255.0
}

#[cfg(test)]
mod frame_timing_tests {
    use super::FrameTimings;
    use std::time::{Duration, Instant};

    #[test]
    fn a_one_second_sample_is_flushed_and_restarts() {
        let mut timings = FrameTimings::default();
        let start = Instant::now();
        // 100 frames ten milliseconds apart: the sample stays open.
        for index in 0..100 {
            timings.record(
                Duration::from_millis(5),
                Duration::from_millis(1),
                Duration::from_millis(2),
                start + Duration::from_millis(index * 10),
            );
        }
        // `render_root` accumulates panel time here until the frame is
        // recorded; the flush one frame later must clear it too.
        timings.panels_pending = Duration::from_millis(7);
        timings.record(
            Duration::from_millis(5),
            Duration::from_millis(1),
            Duration::from_millis(2),
            start + Duration::from_millis(1000),
        );
        assert_eq!(
            timings.frames, 0,
            "the sample should be flushed once a second elapses"
        );
        assert_eq!(timings.sync_total, Duration::ZERO);
        assert_eq!(timings.panels_total, Duration::ZERO);
        assert_eq!(
            timings.panels_pending,
            Duration::ZERO,
            "the flush must clear the pending panel time for the next sample"
        );
        // The next sample starts from zero and counts only its own frames.
        timings.record(
            Duration::from_millis(5),
            Duration::from_millis(1),
            Duration::from_millis(2),
            start + Duration::from_millis(1010),
        );
        assert_eq!(timings.frames, 1);
        assert_eq!(timings.sync_total, Duration::from_millis(1));
        assert_eq!(timings.panels_total, Duration::from_millis(2));
    }

    #[test]
    fn an_idle_gap_does_not_dilute_the_frame_rate() {
        let mut timings = FrameTimings::default();
        let start = Instant::now();
        timings.record(
            Duration::from_millis(5),
            Duration::ZERO,
            Duration::ZERO,
            start,
        );
        // Three idle seconds, then one frame: the sample restarts instead of
        // reporting one frame over three seconds.
        timings.record(
            Duration::from_millis(5),
            Duration::ZERO,
            Duration::ZERO,
            start + Duration::from_secs(3),
        );
        assert_eq!(timings.frames, 1);
    }
}

#[cfg(test)]
mod viewer_anchor_tests {
    use super::viewer_anchor;

    #[test]
    fn pointer_anchor_is_relative_to_the_viewer_area() {
        assert_eq!(viewer_anchor(120.0, 240.0, 60.0), (120.0, 180.0));
        assert_eq!(viewer_anchor(10.0, 20.0, 0.0), (10.0, 20.0));
    }
}
