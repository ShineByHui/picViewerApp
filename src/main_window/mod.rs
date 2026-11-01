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
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use futures::channel::oneshot;

use gpui_kit::{
    AnyElement, Bounds, ClipboardEntry, ClipboardItem, ClipboardString, Context, ExternalPaths,
    FocusHandle, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, PinchEvent,
    Pixels, Point, Priority, RenderImage, ScrollDelta, ScrollWheelEvent, SharedString, Size, Task,
    Window, div, img, prelude::*, px, rgb, size,
};

mod actions;
mod animation;
mod chrome;
mod clipboard;
mod context_menu;
mod document_controller;
mod document_service;
mod export;
mod file_ops;
mod menu_bar;
mod playback;
mod resample_controller;
mod session;
mod view;
mod viewport_controller;

use chrome::*;
use document_service::*;
use playback::*;
use resample_controller::*;
use session::*;
use viewport_controller::*;

use crate::{
    actions::*,
    app_state::{self, AppState, CommandState},
    dialogs::info::FileInfo,
    errors::{FileOpErrorKind, ImageError, ImageErrorKind},
    folder::Folder,
    image_document::{
        ColorSpaceMode, DocumentOrigin, ImageDocument, ImageMeta, ImageTransform, MemorySource,
    },
    settings::Settings,
    shortcuts,
    theme::{Palette, icons},
    ui::menu::{self, MenuClose, MenuEntry, MenuHover, MenuSelect},
    viewport::{self, ViewState},
};

/// Animations resample per frame on the render thread; keep that under a
/// budget so playback stays smooth.
const ANIMATION_RESAMPLE_BUDGET: u64 = 4_000_000;

/// Keep a few resampled frames around (current + lookahead) without pinning
/// hundreds of megabytes: at the 4MP budget each frame is ~16 MiB.
const ANIMATION_RESAMPLE_CACHE: usize = 4;
/// How many frames ahead of the playhead to pre-resample.
const ANIMATION_RESAMPLE_LOOKAHEAD: usize = 2;

/// A slideshow interval only starts once the current image is on screen, so a
/// slow decode never advances the folder twice. This caps the wait so one
/// unreadable file cannot park the slideshow forever.
const SLIDESHOW_LOAD_WAIT_MS: u32 = 20_000;
/// How often the slideshow re-checks whether the image finished loading.
const SLIDESHOW_LOAD_POLL_MS: u32 = 25;
/// If decoding takes longer than the slideshow interval, the frame still gets
/// this much screen time before the next step instead of flashing past.
const MIN_SLIDE_DISPLAY_MS: u64 = 250;

/// Cache key for the display-sized texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ResampleKey {
    frame: usize,
    width: u32,
    height: u32,
    smooth: bool,
}

#[derive(Clone, Copy)]
struct ContextMenuState {
    position: Point<Pixels>,
    open_submenu: Option<usize>,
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
    titlebar_mode: i32,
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
            titlebar_mode: settings.titlebar_mode,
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

pub struct MainWindow {
    focus_handle: FocusHandle,
    context_menu: Option<ContextMenuState>,
    color_mode: ColorSpaceMode,
    /// Menu/command enablement snapshot derived from this window.
    commands: CommandState,
    session: DocumentSession,
    service: DocumentService,
    viewport: ViewportController,
    resample: ResampleController,
    playback: SlideshowController,
    chrome: WindowChrome,
}

impl MainWindow {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            context_menu: None,
            color_mode: color_mode(cx),
            commands: CommandState::default(),
            session: DocumentSession::default(),
            service: DocumentService::default(),
            viewport: ViewportController::default(),
            resample: ResampleController::default(),
            playback: SlideshowController::default(),
            chrome: WindowChrome::default(),
        }
    }

    pub fn with_image(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut window = Self::new(cx);
        window.chrome.launched_with_image = true;
        // Decode in the background so the window appears immediately; the
        // viewer shows its loading state until the first frame is installed.
        window.open_path(path, true, cx);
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
        let viewport = viewer_size(settings.menu_bar_enabled, window);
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
    pub fn suppress_recents_recording(&mut self) {
        self.session.record_recents = false;
    }

    /// Disable the automatic window-to-image resize. Used by the headless
    /// snapshot harness so captures keep their fixed size.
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
            menu_height: menu_bar::inset(settings.menu_bar_enabled),
            min_percentage: settings.min_window_resized_percentage.clamp(1, 100) as f32 / 100.0,
            max_percentage: settings.max_window_resized_percentage.clamp(1, 100) as f32 / 100.0,
        });
        Some(size(px(width), px(height)))
    }

    pub(crate) fn trim_cache(&mut self) {
        self.service.trim_cache();
    }

    fn schedule_preload(&mut self, cx: &mut Context<Self>) {
        let settings = app_state::state(cx).settings().clone();
        let mode = color_mode(cx);
        self.service.schedule_preload(
            self.session.folder.as_ref(),
            &settings,
            self.session.rotation,
            mode,
            self.session.file_path_owned(),
            cx,
        );
    }

    /// Move the folder cursor and open the neighbouring file. Returns false when
    /// there is nowhere to go (end of the folder without looping), which is how
    /// the slideshow knows to stop.
    fn step_file(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let loop_enabled = app_state::state(cx).settings().loop_folders_enabled;
        let path = self
            .session
            .folder
            .as_mut()
            .and_then(|folder| folder.step(delta, loop_enabled));
        match path {
            Some(path) => {
                self.open_path(path, false, cx);
                true
            }
            None => false,
        }
    }

    fn go_first(&mut self, cx: &mut Context<Self>) {
        let path = self.session.folder.as_mut().and_then(Folder::first);
        if let Some(path) = path {
            self.open_path(path, false, cx);
        }
    }

    fn go_last(&mut self, cx: &mut Context<Self>) {
        let path = self.session.folder.as_mut().and_then(Folder::last);
        if let Some(path) = path {
            self.open_path(path, false, cx);
        }
    }

    fn go_random(&mut self, cx: &mut Context<Self>) {
        let path = self.session.folder.as_mut().and_then(Folder::random);
        if let Some(path) = path {
            self.open_path(path, false, cx);
        }
    }

    fn reload_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.session.file_path_owned() else {
            return;
        };
        self.service.remove_cached(&path);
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

    fn fit_scale(&self, settings: &Settings, window: &Window) -> Option<f32> {
        let document = self.session.document.as_ref()?;
        let viewport = viewer_size(settings.menu_bar_enabled, window);
        Some(viewport::fit_scale(
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            document.meta.width as f32,
            document.meta.height as f32,
            settings.crop_mode,
            settings.past_actual_size_enabled,
            window.scale_factor(),
        ))
    }

    fn zoom_to_scale(
        &mut self,
        target: f32,
        anchor: Option<(f32, f32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = &self.session.document else {
            return;
        };
        let width = document.meta.width as f32;
        let height = document.meta.height as f32;
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let settings = app_state::state(cx).settings().clone();
        let Some(fit) = self.fit_scale(&settings, window) else {
            return;
        };
        let viewport = viewer_size(settings.menu_bar_enabled, window);
        let ratio = window.scale_factor();
        let min = viewport::min_scale(ratio);
        let max = viewport::max_scale(ratio, fit, settings.scaling_two_enabled);
        self.viewport.view.zoom_to(
            target,
            anchor,
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            width,
            height,
            min,
            max,
        );
        cx.notify();
    }

    fn zoom_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let step = app_state::state(cx).settings().scale_factor.max(1) as f32 / 100.0;
        let target = self.viewport.view.scale * (1.0 + step);
        self.zoom_to_scale(target, None, window, cx);
    }

    fn zoom_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let step = app_state::state(cx).settings().scale_factor.max(1) as f32 / 100.0;
        let target = self.viewport.view.scale / (1.0 + step);
        self.zoom_to_scale(target, None, window, cx);
    }

    fn reset_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = app_state::state(cx).settings().clone();
        if let Some(fit) = self.fit_scale(&settings, window) {
            self.viewport.view.reset_fit(fit);
            cx.notify();
        }
    }

    fn original_size(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.viewport.view.set_original(window.scale_factor());
        cx.notify();
    }

    fn handle_scroll(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
            let viewport = viewer_size(settings.menu_bar_enabled, window);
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
            // only runs for an explicit "Show File Info", never while browsing.
            info.apply_meta(&meta);
        }
        crate::windows::open_info_window(cx, info);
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

    fn command_state(&self) -> CommandState {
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
            active_image_path: self.session.file_path_owned(),
        }
    }

    /// Keep the global (active-window) command snapshot in sync.
    fn publish_menu_state(&mut self, cx: &mut Context<Self>) {
        let entity = cx.entity();
        let entity_id = entity.entity_id();
        let desired = self.command_state();
        let (active, active_id) = {
            let state = cx.global::<AppState>();
            (
                state.active_main.is_none()
                    || state
                        .active_main
                        .as_ref()
                        .map(|view| view.entity_id() == entity_id)
                        .unwrap_or(false),
                state.active_main.as_ref().map(|view| view.entity_id()),
            )
        };
        // Keep the Window menu list in sync even for background windows.
        {
            let title = self.session.title_text.to_string();
            let state = cx.global_mut::<AppState>();
            if state.window_titles.get(&entity_id) != Some(&title) {
                state.window_titles.insert(entity_id, title);
            }
        }
        self.commands = desired.clone();
        if !active {
            return;
        }
        let current = cx.global::<AppState>().commands.clone();
        if active_id == Some(entity_id) && current == desired {
            return;
        }
        {
            let state = cx.global_mut::<AppState>();
            state.active_main = Some(entity);
            state.commands = desired.clone();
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
        cx.set_menus(crate::app_menu::build(cx));
    }

    fn refresh_file_info(&self, cx: &mut Context<Self>) {
        let (window, view) = {
            let state = app_state::state(cx);
            (state.dialogs.info.window, state.dialogs.info.view.clone())
        };
        let (Some(window), Some(view)) = (window, view) else {
            return;
        };
        let visible = window
            .update(cx, |_, window, _| window.is_visible())
            .unwrap_or(false);
        if !visible {
            return;
        }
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
        view.update(cx, |this, cx| this.set_info(info, cx));
    }

    fn apply_transform(&mut self, transform: ImageTransform, cx: &mut Context<Self>) {
        // Track the rotation that subsequent images inherit; mirror/flip are
        // per-image only. Rotating with no image loaded is a no-op, like qView.
        let next_rotation = match transform {
            ImageTransform::Rotate90 => Some((self.session.rotation + 90) % 360),
            ImageTransform::Rotate180 => Some((self.session.rotation + 180) % 360),
            ImageTransform::Rotate270 => Some((self.session.rotation + 270) % 360),
            ImageTransform::Mirror | ImageTransform::Flip => None,
        };
        let Some(document) = &self.session.document else {
            return;
        };
        match document.transformed(transform) {
            Ok(transformed) => {
                let rotation_changed = next_rotation.is_some_and(|rotation| {
                    let changed = rotation != self.session.rotation;
                    self.session.rotation = rotation;
                    changed
                });
                if rotation_changed {
                    // Cached neighbours were decoded with the old orientation.
                    self.service.clear_cache();
                }
                self.session.document = Some(transformed.clone());
                self.service
                    .set_current_document_bytes(transformed.memory_estimate());
                if let Some(backup) = self.session.proxy_backup.take() {
                    self.session.proxy_backup = backup.transformed(transform).ok();
                }
                self.session.image_width = transformed.meta.width;
                self.session.image_height = transformed.meta.height;
                self.reset_animation(cx);
                if rotation_changed {
                    self.schedule_preload(cx);
                }
                self.viewport.view = ViewState::default();
                self.publish_menu_state(cx);
                self.refresh_file_info(cx);
                cx.notify();
            }
            Err(error) => {
                crate::windows::open_alert(cx, crate::ui::error_text::image_message(&error))
            }
        }
    }

    fn schedule_recents_save(&mut self, cx: &mut Context<Self>) {
        self.session.recents_dirty = true;
        if self.session.recents_save_task.is_some() {
            return;
        }
        self.session.recents_save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.session.recents_save_task = None;
                if this.session.recents_dirty {
                    this.session.recents_dirty = false;
                    cx.global_mut::<AppState>().save();
                }
            });
        }));
    }

    fn schedule_geometry_save(
        &mut self,
        bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let geometry = crate::settings::WindowGeometry {
            x: bounds.origin.x.as_f32(),
            y: bounds.origin.y.as_f32(),
            width: bounds.size.width.as_f32(),
            height: bounds.size.height.as_f32(),
        };
        self.chrome.pending_geometry = Some(geometry);
        if self.chrome.geometry_save_task.is_some() {
            return;
        }
        self.chrome.geometry_save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.chrome.geometry_save_task = None;
                let Some(geometry) = this.chrome.pending_geometry.take() else {
                    return;
                };
                let state = cx.global_mut::<AppState>();
                if state.prefs.window_geometry.as_ref() != Some(&geometry) {
                    state.prefs.window_geometry = Some(geometry);
                    state.save();
                }
            });
        }));
    }

    pub fn save_window_geometry(
        &mut self,
        bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let geometry = crate::settings::WindowGeometry {
            x: bounds.origin.x.as_f32(),
            y: bounds.origin.y.as_f32(),
            width: bounds.size.width.as_f32(),
            height: bounds.size.height.as_f32(),
        };
        let state = cx.global_mut::<AppState>();
        if state.prefs.window_geometry.as_ref() != Some(&geometry) {
            state.prefs.window_geometry = Some(geometry);
            state.save();
        }
    }

    fn schedule_resample(&mut self, scale_factor: f32, cx: &mut Context<Self>) {
        if self.resample.debounce.is_some() {
            return;
        }
        self.resample.debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.resample.debounce = None;
                this.request_resample(scale_factor, cx);
            });
        }));
    }

    /// Rebuild the display-sized texture when the viewport zoom changed.
    ///
    /// Mirrors qView's `scaleExpensively()`: debounce 50ms, skip near-original
    /// sizes, and fall back to the full-resolution texture past 3x zoom.
    fn request_resample(&mut self, scale_factor: f32, cx: &mut Context<Self>) {
        let Some((image_width, image_height, frame_count)) =
            self.session.document.as_ref().map(|document| {
                (
                    document.meta.width,
                    document.meta.height,
                    document.meta.frames.max(1),
                )
            })
        else {
            return;
        };
        let settings = app_state::state(cx).settings().clone();
        let zoom = self.viewport.view.scale;
        let display = (
            image_width as f32 * zoom * scale_factor,
            image_height as f32 * zoom * scale_factor,
        );
        let Some((width, height)) = crate::resample::target_size(
            image_width,
            image_height,
            display,
            settings.scaling_enabled,
            settings.scaling_two_enabled,
            zoom,
        ) else {
            self.resample.resampled = None;
            self.resample.clear_animation_resamples();
            self.resample.target = None;
            return;
        };
        let smooth = crate::resample::Resample::from_filtering_enabled(settings.filtering_enabled)
            == crate::resample::Resample::Smooth;
        // Magnifying with the smooth kernel would only double-blur what the GPU
        // already interpolates, so leave those to the GPU. Nearest resampling is
        // still worth it: it is what makes pixel art crisp past 100%.
        if width > image_width && height > image_height && smooth {
            self.resample.resampled = None;
            self.resample.clear_animation_resamples();
            self.resample.target = None;
            return;
        }
        self.resample.target = Some((width, height, smooth));
        self.resample.clear_animation_resamples();
        if frame_count > 1 {
            // Animations pre-resample current + lookahead in the background.
            self.resample.resampled = None;
            self.resample.prefetch_animation_resamples(
                self.session.document.as_ref(),
                &mut self.playback,
                cx,
            );
            return;
        }
        let key = ResampleKey {
            frame: 0,
            width,
            height,
            smooth,
        };
        if self.resample.resampled.as_ref().map(|(cached, _)| *cached) == Some(key) {
            return;
        }
        // Drop the stale texture so the viewer keeps drawing the original while
        // the new one is being produced.
        self.resample.resampled = None;
        let Some(source) =
            self.resample
                .current_render(self.session.document.as_ref(), &mut self.playback, cx)
        else {
            return;
        };
        let frames = frame_count as usize;
        let resample = if smooth {
            crate::resample::Resample::Smooth
        } else {
            crate::resample::Resample::Nearest
        };
        self.resample.generation = self.resample.generation.wrapping_add(1);
        let generation = self.resample.generation;
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::High, async move {
                let started = Instant::now();
                let result =
                    crate::resample::resize_render_image(&source, width, height, resample, frames);
                crate::log_debug!(
                    "resample still to {}x{} ({} frame(s)) took {:?}",
                    width,
                    height,
                    frames,
                    started.elapsed()
                );
                result
            });
        self.resample.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.resample.generation != generation {
                    return;
                }
                this.resample.task = None;
                if let Some(image) = result {
                    this.resample.resampled = Some((key, image));
                    cx.notify();
                }
            });
        }));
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
    pub fn folder_ready(&self) -> bool {
        !self.session.folder_scan_inflight && self.session.folder.is_some()
    }

    /// Whether a decoded document is installed and no load is in flight.
    #[doc(hidden)]
    pub fn image_ready(&self) -> bool {
        self.session.document.is_some() && !self.session.loading
    }

    fn toggle_full_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fullscreen = !window.is_fullscreen();
        window.toggle_fullscreen();
        self.commands.fullscreen = fullscreen;
        self.publish_menu_state(cx);
        cx.notify();
    }

    fn window_title(&self, settings: &RenderSettings) -> SharedString {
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
                if self.session.folder.is_none() && self.session.folder_scan_inflight {
                    let label = crate::i18n::t("Scanning...").to_string();
                    match self.session.folder_scan_progress {
                        Some((done, total)) if total > 0 => format!("{label} {done}/{total}"),
                        _ => label,
                    }
                } else {
                    format!("{position}/{count}")
                };
            match settings.titlebar_mode {
                0 => crate::theme::APP_NAME.into(),
                1 => name,
                2 => format!("{position_label} - {name}").into(),
                3 => format!(
                    "{position_label} - {name} - {}x{} - {} - {}",
                    self.session.image_width,
                    self.session.image_height,
                    crate::dialogs::info::format_bytes(self.session.image_size_bytes),
                    crate::theme::APP_NAME
                )
                .into(),
                _ => crate::theme::APP_NAME.into(),
            }
        } else {
            crate::theme::APP_NAME.into()
        }
    }
}

impl gpui_kit::Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (settings, fullscreen) = self.sync_window_state(window, cx);
        self.render_root(settings, fullscreen, window, cx)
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
fn viewer_size(menu_bar_enabled: bool, window: &Window) -> Size<Pixels> {
    let viewport = window.viewport_size();
    let inset = px(menu_bar::inset(menu_bar_enabled));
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

fn animation_target_within_budget(width: u32, height: u32) -> bool {
    (width as u64).saturating_mul(height as u64) <= ANIMATION_RESAMPLE_BUDGET
}

fn perceived_brightness(color: u32) -> f32 {
    let r = ((color >> 16) & 0xFF) as f32;
    let g = ((color >> 8) & 0xFF) as f32;
    let b = (color & 0xFF) as f32;
    (r * 0.299 + g * 0.587 + b * 0.114) / 255.0
}
