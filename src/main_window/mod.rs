//! The image window: qView's chrome plus the viewer core.
//!
//! Images are decoded in `image_document`, positioned by the pure `viewport`
//! math, and navigated through `folder`. Loading, resampling, playback and
//! window chrome live in the controllers declared below.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use futures::channel::oneshot;

use gpui_kit::{
    AnyElement, Bounds, ClipboardEntry, ClipboardItem, ClipboardString, Context, ExternalPaths,
    FocusHandle, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, PinchEvent,
    Pixels, Point, Priority, RenderImage, ScrollDelta, ScrollEvent, SharedString, Size, Task,
    Window, div, img, prelude::*, px, rgb, size,
};

use crate::frame_bridge::{GpuFrame, gpu, gpu_all};

mod actions;
mod animation;
mod chrome;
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
mod inspector;
mod menu_bar;
mod navigation;
mod navigator;
mod playback;
mod proxy;
mod resample_controller;
mod session;
mod sidebar;
mod texture;
mod thumbnails;
mod tool_bar;
mod transform;
mod view;
mod view_sync;
mod viewport_controller;

use chrome::*;
use document_service::*;
use empty_state::*;
use find::*;
use inspector::*;
use navigator::*;
use playback::*;
use resample_controller::*;
use session::*;
use sidebar::*;
use texture::*;
use thumbnails::*;
use view_sync::*;
use viewport_controller::*;

use crate::thumbnail_cache::{ThumbKey, ThumbOwner, ThumbnailCache, decode_cover};

use crate::{
    actions::*,
    app_state::{self, AppState, CommandState},
    errors::{FileOpErrorKind, ImageError, ImageErrorKind},
    folder::Folder,
    image_document::{
        ColorSpaceMode, DocumentOrigin, ImageDocument, ImageMeta, ImageTransform, MemorySource,
    },
    settings::Settings,
    theme::{Palette, icons},
    ui::{
        menu::{self, MenuClose, MenuEntry, MenuHover, MenuSelect},
        numeric::NumericEdit,
    },
    viewport::{self, ViewState},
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
}

#[derive(Clone)]
struct DeletedFile {
    trash_path: PathBuf,
    original_path: PathBuf,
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
    /// Start of the current one-second sample.
    since: Option<std::time::Instant>,
    last_frame: Option<std::time::Instant>,
}

impl FrameTimings {
    fn record(&mut self, elapsed: std::time::Duration, now: std::time::Instant) {
        // A gap longer than a second means the window simply was not repainting;
        // keeping that time in the sample would report a frame rate that has
        // nothing to do with drawing cost.
        if let Some(last) = self.last_frame
            && now.duration_since(last) > std::time::Duration::from_secs(1)
        {
            self.frames = 0;
            self.total = std::time::Duration::ZERO;
            self.worst = std::time::Duration::ZERO;
            self.since = Some(now);
        }
        let since = *self.since.get_or_insert(now);
        self.frames = self.frames.saturating_add(1);
        self.total += elapsed;
        self.worst = self.worst.max(elapsed);
        self.last_frame = Some(now);
        let window = now.duration_since(since);
        if window < std::time::Duration::from_secs(1) || self.frames == 0 {
            return;
        }
        crate::log_debug!(
            "render: {:.0} frame/s, avg {:.2} ms, worst {:.2} ms",
            self.frames as f64 / window.as_secs_f64(),
            self.total.as_secs_f64() * 1000.0 / self.frames as f64,
            self.worst.as_secs_f64() * 1000.0,
        );
        self.frames = 0;
        self.total = std::time::Duration::ZERO;
        self.worst = std::time::Duration::ZERO;
        self.since = Some(now);
    }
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
    /// Editing buffer for the quick bar's zoom percentage.
    zoom_edit: NumericEdit,
    /// File finder overlay (⌘F) state.
    find: Finder,
    resample: ResampleController,
    navigator: NavigatorController,
    empty_state: EmptyStateController,
    sidebar: SidebarController,
    inspector: Inspector,
    playback: SlideshowController,
    /// Per-window "keep above other windows" state; session-only, the native
    /// window level is applied on toggle.
    always_on_top: bool,
    chrome: WindowChrome,
    frame_timings: FrameTimings,
}

impl MainWindow {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let documents = app_state::state(cx).services.documents.clone();
        let thumbnails = app_state::state(cx).services.thumbnails.clone();
        let owner = cx.entity().entity_id().as_u64();
        let sidebar_owner = ThumbOwner::sidebar(owner);
        let guide_owner = ThumbOwner::guide(owner);
        Self {
            focus_handle: cx.focus_handle(),
            context_menu: None,
            color_mode: color_mode(cx),
            commands: CommandState::default(),
            session: DocumentSession::default(),
            service: DocumentService::new(documents, owner),
            viewport: ViewportController::default(),
            view_sync: ViewSyncState::default(),
            zoom_edit: NumericEdit::new(cx),
            find: Finder::new(cx),
            resample: ResampleController::default(),
            navigator: NavigatorController::default(),
            empty_state: EmptyStateController::new(thumbnails.clone(), guide_owner),
            sidebar: SidebarController::new(thumbnails, sidebar_owner),
            inspector: Inspector::default(),
            playback: SlideshowController::default(),
            always_on_top: false,
            chrome: WindowChrome::default(),
            frame_timings: FrameTimings::default(),
        }
    }

    pub fn with_image(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut window = Self::new(cx);
        window.chrome.launched_with_image = true;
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

    /// Keep the snapshot harness from modifying the user's recent-files list.
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn suppress_recents_recording(&mut self) {
        self.session.record_recents = false;
    }

    /// Disable the automatic window-to-image resize. Used by the headless
    /// snapshot harness so captures keep their fixed size.
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn suppress_window_resize(&mut self) {
        self.chrome.pending_window_resize = false;
        self.chrome.first_image_loaded = true;
        self.chrome.resize_suppressed = true;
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

    fn reload_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.session.file_path_owned() else {
            return;
        };
        self.service.remove_cached(&path);
        // Reload is the user's "refresh from disk" action: ignore the
        // directory-mtime reuse fast path.
        self.session.folder_scan.force = true;
        self.open_path(path, true, cx);
    }

    fn reveal_in_finder(&self) {
        let Some(path) = self.session.file_path() else {
            return;
        };
        if let Err(error) = crate::platform::current().reveal_in_file_manager(path) {
            crate::log_warn!("{error}");
        }
    }

    fn handle_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.document.is_none() || self.context_menu.is_some() {
            return;
        }
        let settings = app_state::state(cx).settings().clone();
        // qView: Zoom mode always zooms; Scroll mode always pans; Auto pans
        // for touchpads (pixel deltas) and zooms for mouse wheels. Ctrl/⌘
        // temporarily flips the behaviour.
        let mut dont_zoom = match settings.scroll_zoom {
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
            let viewport = viewer_size(settings.menu_bar_enabled, settings.hide_titlebar, window);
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
            let step = settings.scale_factor.max(1) as f32 / 100.0;
            let factor =
                if settings.fractional_zoom || matches!(event.delta, ScrollDelta::Pixels(_)) {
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
            let anchor = settings
                .cursor_zoom
                .then_some((event.position.x.as_f32(), event.position.y.as_f32()));
            self.zoom_to_scale(target, anchor, window, cx);
        }
        cx.notify();
    }

    fn file_name(&self) -> String {
        self.session.display_name().unwrap_or("").to_string()
    }

    fn show_file_info(&mut self, cx: &mut Context<Self>) {
        if self.inspector.open {
            self.inspector.open = false;
        } else if self.session.file_path().is_some() || self.session.document.is_some() {
            // Paint the panel immediately from the decoded document; the
            // filesystem snapshot arrives from `refresh_file_info`, so opening
            // the panel never blocks on a slow volume.
            self.inspector.set_info(self.file_info_without_stat());
            self.inspector.open = true;
            self.refresh_file_info(cx);
        }
        cx.notify();
    }

    /// Metadata known without touching the filesystem.
    fn file_info_without_stat(&self) -> FileInfo {
        match self.session.document.as_ref() {
            Some(document) => FileInfo::from_document(document),
            None => self
                .session
                .file_path()
                .map(FileInfo::from_path_name)
                .unwrap_or_default(),
        }
    }

    fn current_file_info(&self) -> FileInfo {
        let mut info = match self.session.file_path() {
            Some(path) => FileInfo::from_path(path),
            None => self
                .session
                .document
                .as_ref()
                .map(FileInfo::from_document)
                .unwrap_or_else(|| FileInfo {
                    name: self.session.display_name().unwrap_or("").to_string(),
                    ..Default::default()
                }),
        };
        if self.session.file_path().is_some()
            && let Some(document) = &self.session.document
        {
            info.apply_document(document);
        }
        if self.session.document.is_none()
            && let Some(path) = self.session.file_path()
            && let Ok(meta) = crate::image_document::ImageMeta::read(path)
        {
            // Decode failed, but the header still tells us the dimensions. This
            // only runs while the inspector is open, never while browsing.
            info.apply_meta(&meta);
        }
        info
    }

    fn rename_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.session.file_path_owned() else {
            return;
        };
        crate::windows::open_rename_window(cx, path, self.file_name());
    }

    fn open_with(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.session.file_path_owned() else {
            return;
        };
        crate::windows::open_open_with_window(cx, path);
    }

    fn open_with_index(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(path) = self.session.file_path_owned() else {
            return;
        };
        let apps = crate::platform::current().list_open_with_apps(&path, None);
        let Some(app) = apps.get(index) else {
            self.open_with(cx);
            return;
        };
        if let Err(error) = crate::platform::current().open_with(&path, &app.path) {
            let error = error.or_kind(FileOpErrorKind::OpenWith);
            crate::log_warn!("could not open with app ({:?}): {error}", error.kind());
            crate::windows::open_alert(cx, crate::ui::error_text::file_op_message(&error));
        }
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
            crop_active: app_state::state(cx).ui.crop_active,
            crop_review: app_state::state(cx).ui.crop_review,
            dialog_active: !app_state::state(cx).ui.blocking_dialogs.is_empty(),
            active_image_path: self.session.file_path_owned(),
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

    fn refresh_file_info(&mut self, cx: &mut Context<Self>) {
        if !self.inspector.open {
            return;
        }
        // The chart follows the decoded pixels, so a switch, rotation or reload
        // refreshes it together with the metadata rows.
        self.inspector
            .sync_histogram(self.session.document.as_ref());
        let Some(path) = self.session.file_path_owned() else {
            // Memory-backed images have no filesystem snapshot to read.
            self.inspector.set_info(self.current_file_info());
            cx.notify();
            return;
        };
        self.inspector.generation = self.inspector.generation.wrapping_add(1);
        let generation = self.inspector.generation;
        // Decoded pixels already carry the dimensions and photo metadata; a
        // header read is only needed when the load failed.
        let need_header = self.session.document.is_none();
        let background_path = path.clone();
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::Low, async move {
                let metadata = std::fs::metadata(&background_path).ok();
                let header = need_header
                    .then(|| ImageMeta::read(&background_path).ok())
                    .flatten();
                (metadata, header)
            });
        cx.spawn(async move |this, cx| {
            let (metadata, header) = task.await;
            this.update(cx, |this, cx| {
                if !this.inspector.open
                    || this.inspector.generation != generation
                    || this.session.file_path() != Some(path.as_path())
                {
                    return;
                }
                let mut info = match this.session.document.as_ref() {
                    Some(document) => FileInfo::from_document(document),
                    None => FileInfo::from_path_name(&path),
                };
                if let Some(metadata) = &metadata {
                    info.apply_stat(metadata);
                }
                if let Some(header) = header {
                    info.apply_meta(&header);
                }
                this.inspector.set_info(info);
                cx.notify();
            })
            .ok();
        })
        .detach();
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
        bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.chrome.pending_geometry = Some(Self::geometry_from(bounds));
        self.schedule_persist_save(cx);
    }

    fn geometry_from(
        bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    ) -> crate::settings::WindowGeometry {
        crate::settings::WindowGeometry {
            x: bounds.origin.x.as_f32(),
            y: bounds.origin.y.as_f32(),
            width: bounds.size.width.as_f32(),
            height: bounds.size.height.as_f32(),
        }
    }

    pub fn save_window_geometry(
        &mut self,
        bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let geometry = Self::geometry_from(bounds);
        let state = cx.global_mut::<AppState>();
        if state.prefs.window_geometry.as_ref() != Some(&geometry) {
            state.prefs.window_geometry = Some(geometry);
            state.save();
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

    /// Whether the current image is backed by a real file (path actions work).
    pub fn has_file(&self) -> bool {
        self.session.file_path().is_some()
    }

    /// Whether the background folder scan has finished. Used by UI tests that
    /// depend on folder navigation being available.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn folder_ready(&self) -> bool {
        !self.session.folder_scan.is_scanning() && self.session.folder.is_some()
    }

    /// Number of entries in the installed folder. Used by UI tests that check
    /// whether Reload re-walked the directory.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn folder_len_for_test(&self) -> Option<usize> {
        self.session.folder.as_ref().map(Folder::len)
    }

    /// Whether a decoded document is installed and no load is in flight.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn image_ready(&self) -> bool {
        self.session.document.is_some() && !self.session.is_loading()
    }

    /// Whether the ⌘F finder overlay is open.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn finder_open_for_test(&self) -> bool {
        self.find.is_open()
    }

    /// Number of rows the finder is currently offering.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn finder_match_count_for_test(&self) -> usize {
        self.find.matches().len()
    }

    /// Current zoom scale, for the cross-window sync tests.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn view_scale_for_test(&self) -> f32 {
        self.viewport.view.scale
    }

    /// Current pan offset in logical pixels, for the cross-window sync tests.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn view_pan_for_test(&self) -> (f32, f32) {
        (self.viewport.view.pan_x, self.viewport.view.pan_y)
    }

    /// Pan the image the way the wheel path does, for the cross-window sync
    /// tests. Unlike writing `pan_x` directly this is clamped on the spot, so a
    /// test can drive a window to its own limit the way a user would.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn pan_for_test(&mut self, dx: f32, dy: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = &self.session.document else {
            return;
        };
        let width = document.meta.width as f32;
        let height = document.meta.height as f32;
        let settings = app_state::state(cx).settings().clone();
        let viewport = viewer_size(settings.menu_bar_enabled, settings.hide_titlebar, window);
        self.viewport.view.pan_by(
            dx,
            dy,
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            width,
            height,
        );
        cx.notify();
    }

    /// Whether the installed document is a downscaled proxy. Used by UI tests.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn is_proxy(&self) -> bool {
        self.session
            .document
            .as_ref()
            .is_some_and(ImageDocument::is_proxy)
    }

    /// Size of the display-sized texture currently installed on the GPU, if
    /// any. Used by UI tests to assert that a preset texture was reused instead
    /// of falling back to a background resize.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn display_texture_size(&self) -> Option<(u32, u32)> {
        self.resample
            .resampled
            .as_ref()
            .map(|(key, _)| (key.width, key.height))
    }

    /// Whether the first display-sized texture is still being built (the
    /// viewer is showing its loading state). Used by UI tests.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn awaiting_first_texture(&self) -> bool {
        self.resample.awaiting_first
    }

    /// How many display-sized textures were installed from a background
    /// prescale. Used by UI tests to tell the prescale path from the fallback.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn prescaled_install_count(&self) -> u64 {
        self.resample.prescaled_installs
    }

    /// Test-only observers for the transform orchestration.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn rotation_for_test(&self) -> u16 {
        self.session.rotation
    }

    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn image_size_for_test(&self) -> (u32, u32) {
        (self.session.image_width, self.session.image_height)
    }

    /// Test-only zoom entry point so integration tests can drive the proxy
    /// upgrade/downgrade without synthesising scroll events.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn zoom_for_test(&mut self, target: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_to_scale(target, None, window, cx);
    }

    /// Test-only entry point for the crop window.
    #[doc(hidden)]
    #[cfg(any(debug_assertions, feature = "snapshot"))]
    pub fn crop_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_crop(window, cx);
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
        // Only pay for the clock reads when the numbers will actually be printed.
        let started =
            crate::logging::enabled(crate::logging::Level::Debug).then(std::time::Instant::now);
        let (settings, fullscreen) = self.sync_window_state(window, cx);
        let root = self.render_root(settings, fullscreen, window, cx);
        if let Some(started) = started {
            self.frame_timings
                .record(started.elapsed(), std::time::Instant::now());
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
    // In glass mode the image runs full-bleed under the floating bar so its
    // colours show through the tint.
    let bar_inset = if crate::ui::title_bar::glass_enabled(window, hide_titlebar) {
        0.
    } else {
        crate::ui::title_bar::main_inset(window, hide_titlebar)
    };
    let inset = px(menu_bar::inset(menu_bar_enabled) + bar_inset);
    if viewport.height.as_f32() <= inset.as_f32() {
        return viewport;
    }
    size(viewport.width, viewport.height - inset)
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

/// Release GPUI sprite-atlas entries for textures this window no longer draws.
///
/// `img()` uploads every `RenderImage` into the window's sprite atlas and
/// keeps it there until `drop_image` is called; dropping the `Arc` only frees
/// the CPU buffer. Without this, the GPU footprint grew by roughly one full
/// image for every file the user navigated away from, and by one display-sized
/// texture for every zoom step or animation frame.
///
/// The drop is deferred: callers run during render or an entity update, when
/// the current window is leased out of `App::windows`, and the deferred effect
/// runs after that with every window back in place.
/// Return a document's installed textures to the sprite atlas.
pub(super) fn release_document_images(document: &ImageDocument, cx: &mut Context<MainWindow>) {
    release_images(gpu_all(document.render_images()), cx);
}

pub(super) fn release_images(images: Vec<Arc<RenderImage>>, cx: &mut Context<MainWindow>) {
    if images.is_empty() {
        return;
    }
    crate::log_debug!(
        "releasing {} texture(s) back to the sprite atlas",
        images.len()
    );
    cx.defer(move |cx| {
        for image in images {
            // Release the atlas entry first; if that also released the last
            // other handle, the CPU pixels are dead and can go back now.
            cx.drop_image(image.clone(), None);
            crate::frame_bridge::discard_pages_if_last(&image);
        }
    });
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
        // 101 frames ten milliseconds apart: the sample spans one second.
        for index in 0..=100 {
            timings.record(
                Duration::from_millis(5),
                start + Duration::from_millis(index * 10),
            );
        }
        assert_eq!(
            timings.frames, 0,
            "the sample should be flushed once a second elapses"
        );
    }

    #[test]
    fn an_idle_gap_does_not_dilute_the_frame_rate() {
        let mut timings = FrameTimings::default();
        let start = Instant::now();
        timings.record(Duration::from_millis(5), start);
        // Three idle seconds, then one frame: the sample restarts instead of
        // reporting one frame over three seconds.
        timings.record(Duration::from_millis(5), start + Duration::from_secs(3));
        assert_eq!(timings.frames, 1);
    }
}
