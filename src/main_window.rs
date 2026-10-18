//! The image window: qView's chrome plus the viewer core.
//!
//! Images are decoded in `image_document`, positioned by the pure `viewport`
//! math, and navigated through `folder`. File operations and the remaining
//! viewer features are still intentionally left as action stubs.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui_kit::{
    AnyElement, ClipboardEntry, ClipboardItem, ClipboardString, Context, ExternalPaths,
    FocusHandle, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, PinchEvent,
    Pixels, Point, RenderImage, ScrollDelta, ScrollWheelEvent, SharedString, Size, Task, Window,
    div, img, prelude::*, px, rgb, size,
};

use crate::{
    actions::*,
    app_state::{self, AppState},
    dialogs::info::FileInfo,
    folder::Folder,
    image_document::{ImageDocument, ImageTransform},
    settings::Settings,
    shortcuts,
    theme::{Palette, icons},
    ui::menu::{self, MenuClose, MenuEntry, MenuHover, MenuSelect},
    viewport::{self, ViewState},
};

/// Animations resample per frame on the render thread; keep that under a
/// budget so playback stays smooth.
const ANIMATION_RESAMPLE_BUDGET: u64 = 4_000_000;

/// Cache key for the display-sized texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// A prefetched document plus the rotation it was decoded with. Rotating the
/// viewer invalidates every entry, because the cache stores rotated pixels.
#[derive(Clone)]
struct CachedDocument {
    rotation: u16,
    document: ImageDocument,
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

fn preload_budget(mode: i32) -> u64 {
    match mode {
        0 => 0,
        2 => PRELOAD_EXTENDED_BUDGET,
        _ => PRELOAD_ADJACENT_BUDGET,
    }
}

pub struct MainWindow {
    focus_handle: FocusHandle,
    context_menu: Option<ContextMenuState>,
    image_path: Option<PathBuf>,
    title_text: SharedString,
    image_width: u32,
    image_height: u32,
    image_size_bytes: u64,
    image_error: Option<String>,
    document: Option<ImageDocument>,
    /// Accumulated rotation in degrees, applied to every newly loaded image so
    /// the orientation carries over while browsing (qView's `currentRotation`).
    rotation: u16,
    folder: Option<Folder>,
    folder_sort_key: Option<(i32, bool, bool)>,
    view: ViewState,
    drag: Option<DragState>,
    loading: bool,
    load_token: u64,
    load_task: Option<Task<()>>,
    cache: HashMap<PathBuf, CachedDocument>,
    cache_order: VecDeque<PathBuf>,
    cache_bytes: u64,
    cache_budget: u64,
    record_recents: bool,
    deleted_files: Vec<DeletedFile>,
    animation_frame: usize,
    animation_paused: bool,
    animation_speed: i32,
    /// True while a lazily decoded animation is waiting for the next frame.
    animation_buffering: bool,
    /// Texture resampled to the current display size (qView's `scaleExpensively`).
    resampled: Option<(ResampleKey, Arc<RenderImage>)>,
    /// Target size requested for the current zoom, shared by stills and frames.
    resample_target: Option<(u32, u32, bool)>,
    /// Resampled frame for animations, which are produced on demand per tick.
    animation_resampled: Option<(ResampleKey, Arc<RenderImage>)>,
    resample_task: Option<Task<()>>,
    resample_debounce: Option<Task<()>>,
    resample_generation: u64,
    last_resample_zoom: Option<(u32, u32)>,
    animation_task: Option<Task<()>>,
    slideshow_active: bool,
    slideshow_task: Option<Task<()>>,
    temporary_files: HashSet<PathBuf>,
    recents_dirty: bool,
    recents_save_task: Option<Task<()>>,
    /// Bumped on every copy so a slow background PNG encode cannot overwrite a
    /// newer clipboard entry.
    clipboard_generation: u64,
    applied_hide_titlebar: Option<bool>,
    applied_represented: Option<Option<PathBuf>>,
    color_mode: crate::image_document::ColorSpaceMode,
    pending_geometry: Option<crate::settings::WindowGeometry>,
    geometry_save_task: Option<Task<()>>,
    last_window_bounds: Option<(f32, f32, f32, f32)>,
    preload_inflight: HashSet<PathBuf>,
    preload_mode: i32,
    pending_window_resize: bool,
    first_image_loaded: bool,
    launched_with_image: bool,
    resize_suppressed: bool,
    first_frame: bool,
    applied_dark_mode: Option<bool>,
}

impl MainWindow {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            context_menu: None,
            image_path: None,
            title_text: crate::theme::APP_NAME.into(),
            image_width: 0,
            image_height: 0,
            image_size_bytes: 0,
            image_error: None,
            document: None,
            rotation: 0,
            folder: None,
            folder_sort_key: None,
            view: ViewState::default(),
            drag: None,
            loading: false,
            load_token: 0,
            load_task: None,
            cache: HashMap::new(),
            cache_order: VecDeque::new(),
            cache_bytes: 0,
            cache_budget: 0,
            record_recents: true,
            deleted_files: Vec::new(),
            animation_frame: 0,
            animation_paused: false,
            animation_speed: 100,
            animation_buffering: false,
            resampled: None,
            resample_target: None,
            animation_resampled: None,
            resample_task: None,
            resample_debounce: None,
            resample_generation: 0,
            last_resample_zoom: None,
            animation_task: None,
            slideshow_active: false,
            slideshow_task: None,
            temporary_files: HashSet::new(),
            recents_dirty: false,
            recents_save_task: None,
            clipboard_generation: 0,
            applied_hide_titlebar: None,
            applied_represented: None,
            color_mode: crate::image_document::ColorSpaceMode::Disabled,
            pending_geometry: None,
            geometry_save_task: None,
            last_window_bounds: None,
            preload_inflight: HashSet::new(),
            preload_mode: 0,
            pending_window_resize: false,
            first_image_loaded: false,
            launched_with_image: false,
            resize_suppressed: false,
            first_frame: true,
            applied_dark_mode: None,
        }
    }

    pub fn with_image(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut window = Self::new(cx);
        window.launched_with_image = true;
        // Decode in the background so the window appears immediately; the
        // viewer shows its loading state until the first frame is installed.
        window.open_path(path, true, cx);
        window
    }

    /// Synchronously load an image. Used when opening a window so the first
    /// frame already has its image; navigation reloads in the background.
    pub fn set_image(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let path = self.prepare_open(path, true, cx);
        let token = self.load_token;
        let mode = color_mode(cx);
        let rotation = self.rotation;
        let result =
            ImageDocument::load_with(&path, mode).and_then(|document| document.rotated(rotation));
        self.finish_load(path, token, rotation, result, cx);
    }

    fn prepare_open(
        &mut self,
        path: PathBuf,
        rescan_folder: bool,
        cx: &mut Context<Self>,
    ) -> PathBuf {
        // Make the path absolute without resolving symlinks: deleting or
        // renaming must affect the link the user opened, not its target, and
        // folder navigation must stay in the link's directory (like qView).
        let path = std::path::absolute(&path).unwrap_or(path);
        let settings = app_state::state(cx).settings().clone();
        cx.global_mut::<AppState>().prefs.audit_recents();
        self.image_path = Some(path.clone());
        self.title_text = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(crate::theme::APP_NAME)
            .to_string()
            .into();
        self.image_width = 0;
        self.image_height = 0;
        self.image_size_bytes = 0;
        self.image_error = None;
        self.document = None;
        self.stop_animation();
        self.loading = true;
        self.drag = None;
        self.view = ViewState::default();
        self.pending_window_resize = false;
        self.load_task = None;
        self.load_token = self.load_token.wrapping_add(1);

        let needs_scan = rescan_folder
            || self
                .folder
                .as_ref()
                .and_then(Folder::current)
                .map(|current| current != &path)
                .unwrap_or(true);
        if needs_scan {
            self.folder = Folder::scan(&path, &settings);
        }
        self.folder_sort_key = Some((
            settings.sort_mode,
            settings.sort_descending,
            settings.skip_hidden,
        ));
        self.preload_mode = settings.preloading_mode;
        self.cache_budget = preload_budget(settings.preloading_mode);
        if self.cache_budget == 0 {
            self.clear_cache();
        } else {
            self.trim_cache();
        }

        self.publish_menu_state(cx);
        cx.notify();
        path
    }

    fn open_path(&mut self, path: PathBuf, rescan_folder: bool, cx: &mut Context<Self>) {
        let path = self.prepare_open(path, rescan_folder, cx);
        let token = self.load_token;

        let rotation = self.rotation;
        if let Some(document) = self.take_cached(&path, rotation, cx) {
            self.finish_load(path, token, rotation, Ok(document), cx);
            return;
        }

        let background_path = path.clone();
        let mode = color_mode(cx);
        let task = cx.background_executor().spawn(async move {
            // Rotating on the executor keeps big images and long animations
            // from stalling the UI when the viewer is rotated.
            ImageDocument::load_with(&background_path, mode)
                .and_then(|document| document.rotated(rotation))
        });
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.load_token == token {
                    this.finish_load(path, token, rotation, result, cx);
                }
            })
            .ok();
        }));
    }

    fn finish_load(
        &mut self,
        path: PathBuf,
        token: u64,
        decoded_rotation: u16,
        result: Result<ImageDocument, String>,
        cx: &mut Context<Self>,
    ) {
        if token != self.load_token || self.image_path.as_ref() != Some(&path) {
            return;
        }
        self.loading = false;
        match result {
            Ok(document) => {
                // The user may have rotated while the background load ran; the
                // document was decoded with `decoded_rotation`, so apply the
                // difference before installing it.
                let delta = (self.rotation + 360 - decoded_rotation % 360) % 360;
                let document = match document.rotated(delta) {
                    Ok(document) => document,
                    Err(error) => {
                        self.install_error(error, cx);
                        return;
                    }
                };
                self.install_document(document, cx);
            }
            Err(error) => self.install_error(error, cx),
        }
    }

    fn install_document(&mut self, document: ImageDocument, cx: &mut Context<Self>) {
        // Loaders apply the persisted rotation before handing the document over
        // (see `open_path` / `set_image`), so no pixel work happens here.
        let settings = app_state::state(cx).settings().clone();
        let path = document.path.clone();
        self.cache_budget = preload_budget(settings.preloading_mode);
        self.preload_mode = settings.preloading_mode;
        self.remove_cached(&path);
        self.image_path = Some(path.clone());
        if is_temporary_image(&path) {
            self.temporary_files.insert(path.clone());
            self.cleanup_temporary_files(&path);
        }
        self.title_text = document.name.clone().into();
        self.image_width = document.meta.width;
        self.image_height = document.meta.height;
        self.image_size_bytes = document.meta.file_size;
        self.image_error = None;
        self.document = Some(document.clone());
        self.reset_animation(cx);
        self.view = ViewState::default();
        self.pending_window_resize = self.should_resize_window(cx);
        self.first_image_loaded = true;
        self.loading = false;
        self.trim_cache();

        if self.record_recents {
            cx.global_mut::<AppState>()
                .prefs
                .add_recent(&path.display().to_string());
            crate::platform::current().note_recent_document(&path);
            self.schedule_recents_save(cx);
        }

        self.publish_menu_state(cx);
        self.schedule_preload(cx);
        self.refresh_file_info(cx);
        cx.notify();
    }

    fn install_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.loading = false;
        self.document = None;
        self.stop_animation();
        self.animation_buffering = false;
        self.image_error = Some(error);
        self.image_width = 0;
        self.image_height = 0;
        self.image_size_bytes = 0;
        self.drag = None;
        self.pending_window_resize = false;
        self.first_image_loaded = true;
        self.publish_menu_state(cx);
        self.refresh_file_info(cx);
        cx.notify();
    }

    fn should_resize_window(&self, cx: &Context<Self>) -> bool {
        if self.resize_suppressed {
            return false;
        }
        match app_state::state(cx).settings().window_resize_mode {
            2 => true,
            1 => self.launched_with_image && !self.first_image_loaded,
            _ => false,
        }
    }

    /// Snapshot-only helper: zoom around the viewport centre for a visual
    /// regression capture.
    #[cfg(feature = "snapshot")]
    pub fn preview_zoom(&mut self, factor: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.context_menu = None;
        let Some(document) = &self.document else {
            return;
        };
        let width = document.meta.width as f32;
        let height = document.meta.height as f32;
        let settings = app_state::state(cx).settings().clone();
        let Some(fit) = self.fit_scale(&settings, window) else {
            return;
        };
        let viewport = window.viewport_size();
        let ratio = window.scale_factor();
        self.view.zoom_to(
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
        self.record_recents = false;
    }

    /// Disable the automatic window-to-image resize. Used by the headless
    /// snapshot harness so captures keep their fixed size.
    pub fn suppress_window_resize(&mut self) {
        self.pending_window_resize = false;
        self.first_image_loaded = true;
        self.resize_suppressed = true;
    }

    fn desired_window_size(
        &self,
        settings: &Settings,
        pixel_ratio: f32,
        display_size: Size<Pixels>,
    ) -> Option<Size<Pixels>> {
        let document = self.document.as_ref()?;
        if document.meta.width == 0 || document.meta.height == 0 {
            return None;
        }
        let ratio = pixel_ratio.max(0.1);
        let mut width = document.meta.width as f32 / ratio;
        let mut height = document.meta.height as f32 / ratio;

        let display_width = display_size.width.as_f32().max(1.0);
        let display_height = display_size.height.as_f32().max(1.0);
        let min_percentage = settings.min_window_resized_percentage.clamp(1, 100) as f32 / 100.0;
        let max_percentage = settings.max_window_resized_percentage.clamp(1, 100) as f32 / 100.0;
        let min_width = display_width * min_percentage;
        let min_height = display_height * min_percentage;
        let max_width = display_width * max_percentage;
        let max_height = display_height * max_percentage;

        if width < min_width && height < min_height {
            let factor = (min_width / width).min(min_height / height);
            width *= factor;
            height *= factor;
        } else if width > max_width || height > max_height {
            let factor = (max_width / width).min(max_height / height);
            width *= factor;
            height *= factor;
        }

        width = width.clamp(160.0, display_width);
        height = height.clamp(120.0, display_height);
        Some(size(px(width), px(height)))
    }

    fn take_cached(
        &mut self,
        path: &PathBuf,
        rotation: u16,
        cx: &Context<Self>,
    ) -> Option<ImageDocument> {
        let cached = self.cache.get(path)?;
        if cached.rotation != rotation {
            self.remove_cached(path);
            return None;
        }
        let document = cached.document.clone();
        let current_size = std::fs::metadata(path).ok().map(|metadata| metadata.len());
        if current_size != Some(document.meta.file_size) {
            self.remove_cached(path);
            return None;
        }
        if document.color_mode != color_mode(cx) {
            self.remove_cached(path);
            return None;
        }
        self.remove_cached(path);
        Some(document)
    }

    fn remove_cached(&mut self, path: &PathBuf) {
        if let Some(cached) = self.cache.remove(path) {
            self.cache_bytes = self
                .cache_bytes
                .saturating_sub(cached.document.memory_estimate());
        }
        self.cache_order.retain(|entry| entry != path);
    }

    fn clear_cache(&mut self) {
        self.cache.clear();
        self.cache_order.clear();
        self.cache_bytes = 0;
    }

    fn insert_cache(&mut self, document: ImageDocument, rotation: u16) {
        if self.cache_budget == 0 || self.image_path.as_ref() == Some(&document.path) {
            return;
        }
        let bytes = document.memory_estimate();
        if bytes == 0 || bytes > self.cache_budget / 2 {
            return;
        }
        // Preloading a long animation would pin hundreds of megabytes for a file
        // the user may never open; above 32 MiB decoded it is re-decoded instead.
        const MAX_PRELOADED_ANIMATION_BYTES: u64 = 32 * 1024 * 1024;
        if document.is_animated() && bytes > MAX_PRELOADED_ANIMATION_BYTES {
            return;
        }
        self.remove_cached(&document.path);
        let path = document.path.clone();
        self.cache_bytes = self.cache_bytes.saturating_add(bytes);
        self.cache
            .insert(path.clone(), CachedDocument { rotation, document });
        self.cache_order.push_back(path);
        self.trim_cache();
    }

    fn trim_cache(&mut self) {
        while self.cache_bytes > self.cache_budget || self.cache.len() > 32 {
            let Some(oldest) = self.cache_order.pop_front() else {
                break;
            };
            if let Some(cached) = self.cache.remove(&oldest) {
                self.cache_bytes = self
                    .cache_bytes
                    .saturating_sub(cached.document.memory_estimate());
            }
        }
    }

    fn schedule_preload(&mut self, cx: &mut Context<Self>) {
        let settings = app_state::state(cx).settings().clone();
        if settings.preloading_mode <= 0 {
            return;
        }
        let Some(folder) = &self.folder else {
            return;
        };
        let distance = if settings.preloading_mode >= 2 { 4 } else { 1 };
        let paths: Vec<PathBuf> = (-distance..=distance)
            .filter(|offset| *offset != 0)
            .filter_map(|offset| folder.peek(offset, settings.loop_folders_enabled).cloned())
            .collect();
        for path in paths {
            self.spawn_preload(path, cx);
        }
    }

    fn spawn_preload(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.cache.contains_key(&path) || !self.preload_inflight.insert(path.clone()) {
            return;
        }
        let background_path = path.clone();
        let budget = self.cache_budget;
        let rotation = self.rotation;
        let mode = color_mode(cx);
        let task = cx.background_executor().spawn(async move {
            // qView skips files larger than half of the cache budget. Probe the
            // header on the background thread: for HEIC/AVIF/JXL this reads the
            // whole file, which must not happen while the UI is painting.
            let probe = crate::image_document::ImageMeta::read(&background_path);
            if let Ok(meta) = &probe {
                if meta.file_size > budget / 2
                    || meta.width as u64 * meta.height as u64 * 4 > budget
                {
                    return None;
                }
                // Animations have to be scanned end-to-end to learn their
                // delays, and big ones are mostly decoded only to be rejected
                // by the cache anyway. Leave them to on-demand loading.
                const MAX_PRELOADED_ANIMATION_FILE: u64 = 16 * 1024 * 1024;
                let extension = background_path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .map(|extension| extension.to_ascii_lowercase());
                let animated = matches!(
                    meta.format,
                    image::ImageFormat::Gif | image::ImageFormat::WebP
                ) || matches!(extension.as_deref(), Some("apng"));
                if animated && meta.file_size > MAX_PRELOADED_ANIMATION_FILE {
                    return None;
                }
            }
            // Reuse the probe so the header is not parsed twice.
            let loaded = match probe {
                Ok(meta) => ImageDocument::load_with_known_meta(&background_path, mode, meta),
                Err(_) => ImageDocument::load_with(&background_path, mode),
            };
            loaded.and_then(|document| document.rotated(rotation)).ok()
        });
        cx.spawn(async move |this, cx| {
            let document = task.await;
            this.update(cx, |this, _cx| {
                this.preload_inflight.remove(&path);
                if let Some(document) = document {
                    this.insert_cache(document, rotation);
                }
            })
            .ok();
        })
        .detach();
    }

    fn step_file(&mut self, delta: isize, cx: &mut Context<Self>) {
        let loop_enabled = app_state::state(cx).settings().loop_folders_enabled;
        let path = self
            .folder
            .as_mut()
            .and_then(|folder| folder.step(delta, loop_enabled));
        if let Some(path) = path {
            self.open_path(path, false, cx);
        }
    }

    fn go_first(&mut self, cx: &mut Context<Self>) {
        let path = self.folder.as_mut().and_then(Folder::first);
        if let Some(path) = path {
            self.open_path(path, false, cx);
        }
    }

    fn go_last(&mut self, cx: &mut Context<Self>) {
        let path = self.folder.as_mut().and_then(Folder::last);
        if let Some(path) = path {
            self.open_path(path, false, cx);
        }
    }

    fn go_random(&mut self, cx: &mut Context<Self>) {
        let path = self.folder.as_mut().and_then(Folder::random);
        if let Some(path) = path {
            self.open_path(path, false, cx);
        }
    }

    fn reload_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.image_path.clone() else {
            return;
        };
        self.remove_cached(&path);
        self.open_path(path, true, cx);
    }

    fn reveal_in_finder(&self) {
        let Some(path) = self.image_path.as_ref() else {
            return;
        };
        if let Err(error) = crate::platform::current().reveal_in_file_manager(path) {
            eprintln!("picViewerApp: {error}");
        }
    }

    fn fit_scale(&self, settings: &Settings, window: &Window) -> Option<f32> {
        let document = self.document.as_ref()?;
        let viewport = window.viewport_size();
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
        let Some(document) = &self.document else {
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
        let viewport = window.viewport_size();
        let ratio = window.scale_factor();
        let min = viewport::min_scale(ratio);
        let max = viewport::max_scale(ratio, fit, settings.scaling_two_enabled);
        self.view.zoom_to(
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
        let target = self.view.scale * (1.0 + step);
        self.zoom_to_scale(target, None, window, cx);
    }

    fn zoom_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let step = app_state::state(cx).settings().scale_factor.max(1) as f32 / 100.0;
        let target = self.view.scale / (1.0 + step);
        self.zoom_to_scale(target, None, window, cx);
    }

    fn reset_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = app_state::state(cx).settings().clone();
        if let Some(fit) = self.fit_scale(&settings, window) {
            self.view.reset_fit(fit);
            cx.notify();
        }
    }

    fn original_size(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.view.set_original(window.scale_factor());
        cx.notify();
    }

    fn handle_scroll(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.document.is_none() || self.context_menu.is_some() {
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
            let Some(document) = &self.document else {
                return;
            };
            let width = document.meta.width as f32;
            let height = document.meta.height as f32;
            let viewport = window.viewport_size();
            self.view.pan_by(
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
            let target = self.view.scale * factor;
            let anchor = settings
                .cursor_zoom
                .then_some((event.position.x.as_f32(), event.position.y.as_f32()));
            self.zoom_to_scale(target, anchor, window, cx);
        }
        cx.notify();
    }

    fn file_name(&self) -> String {
        self.image_path
            .as_ref()
            .and_then(|path| path.file_name())
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_string()
    }

    fn show_file_info(&mut self, cx: &mut Context<Self>) {
        let mut info = self
            .image_path
            .as_deref()
            .map(FileInfo::from_path)
            .unwrap_or_default();
        if let Some(document) = &self.document {
            info.apply_document(document);
        } else if let Some(path) = &self.image_path
            && let Ok(meta) = crate::image_document::ImageMeta::read(path)
        {
            // Decode failed, but the header still tells us the dimensions. This
            // only runs for an explicit "Show File Info", never while browsing.
            info.apply_meta(&meta);
        }
        crate::windows::open_info_window(cx, info);
    }

    fn rename_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.image_path.clone() else {
            return;
        };
        crate::windows::open_rename_window(cx, path, self.file_name());
    }

    fn open_with(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.image_path.clone() else {
            return;
        };
        crate::windows::open_open_with_window(cx, path);
    }

    fn open_with_index(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(path) = self.image_path.clone() else {
            return;
        };
        let apps = crate::platform::current().list_open_with_apps(&path, None);
        let Some(app) = apps.get(index) else {
            self.open_with(cx);
            return;
        };
        if let Err(error) = crate::platform::current().open_with(&path, &app.path) {
            crate::windows::open_alert(cx, error);
        }
    }

    fn delete_file(&mut self, permanent: bool, cx: &mut Context<Self>) {
        let Some(path) = self.image_path.clone() else {
            return;
        };
        if let Err(error) = crate::platform::current().check_deletable(&path) {
            crate::windows::open_alert(cx, error);
            return;
        }
        if !permanent && !app_state::state(cx).settings().ask_delete {
            self.perform_delete(path, false, cx);
            return;
        }
        crate::windows::open_delete_confirmation(cx, path, self.file_name(), permanent);
    }

    pub fn perform_delete(&mut self, path: PathBuf, permanent: bool, cx: &mut Context<Self>) {
        if self.image_path.as_ref() != Some(&path) {
            return;
        }
        let platform = crate::platform::current();
        if let Err(error) = platform.check_deletable(&path) {
            crate::windows::open_alert(cx, error);
            return;
        }

        let trash_path = if permanent {
            if let Err(error) = platform.delete_permanently(&path) {
                crate::windows::open_alert(cx, error);
                self.refresh_after_failed_delete(&path, cx);
                return;
            }
            None
        } else {
            match platform.move_to_trash(&path) {
                Ok(trash_path) => Some(trash_path),
                Err(error) => {
                    crate::windows::open_alert(cx, error);
                    self.refresh_after_failed_delete(&path, cx);
                    return;
                }
            }
        };

        if let Some(trash_path) = trash_path {
            self.deleted_files.push(DeletedFile {
                trash_path,
                original_path: path.clone(),
            });
        }
        self.remove_cached(&path);

        let settings = app_state::state(cx).settings().clone();
        let next_path = self.folder.as_mut().and_then(|folder| {
            if folder.current() == Some(&path) {
                folder.remove_current(settings.after_delete, settings.loop_folders_enabled)
            } else {
                None
            }
        });
        self.clear_current_image(cx);
        if let Some(next_path) = next_path {
            self.open_path(next_path, false, cx);
        }
    }

    /// qView reopens the image when deletion fails so the viewer never sits on
    /// a half-cleared document.
    fn refresh_after_failed_delete(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        self.remove_cached(&path.to_path_buf());
        self.open_path(path.to_path_buf(), true, cx);
    }

    pub fn open_path_from_dialog(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.stop_slideshow(cx);
        self.open_path(path, true, cx);
    }

    pub fn perform_rename(&mut self, old_path: PathBuf, new_path: PathBuf, cx: &mut Context<Self>) {
        if self.image_path.as_ref() != Some(&old_path) {
            return;
        }
        self.stop_slideshow(cx);
        self.remove_cached(&old_path);
        self.open_path(new_path, true, cx);
    }

    fn undo_delete(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.deleted_files.pop() else {
            self.refresh_undo_state(cx);
            return;
        };
        if let Err(error) =
            crate::platform::current().restore_from_trash(&entry.trash_path, &entry.original_path)
        {
            self.deleted_files.push(entry);
            crate::windows::open_alert(cx, error);
            self.refresh_undo_state(cx);
            return;
        }
        self.open_path(entry.original_path.clone(), true, cx);
        self.refresh_undo_state(cx);
    }

    fn clear_current_image(&mut self, cx: &mut Context<Self>) {
        self.resampled = None;
        self.resample_generation = self.resample_generation.wrapping_add(1);
        self.image_path = None;
        self.document = None;
        self.stop_animation();
        if self.slideshow_active {
            self.stop_slideshow(cx);
        }
        self.image_error = None;
        self.title_text = crate::theme::APP_NAME.into();
        self.image_width = 0;
        self.image_height = 0;
        self.image_size_bytes = 0;
        self.view = ViewState::default();
        self.drag = None;
        self.loading = false;
        self.pending_window_resize = false;
        self.publish_menu_state(cx);
        self.refresh_file_info(cx);
        cx.notify();
    }

    fn refresh_undo_state(&self, cx: &mut Context<Self>) {
        self.publish_menu_state(cx);
        cx.notify();
    }

    /// Keep the global (active-window) menu state in sync with this window.
    fn publish_menu_state(&self, cx: &mut Context<Self>) {
        let entity = cx.entity();
        let entity_id = entity.entity_id();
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
            let title = self.title_text.to_string();
            let state = cx.global_mut::<AppState>();
            if state.window_titles.get(&entity_id) != Some(&title) {
                state.window_titles.insert(entity_id, title);
            }
        }
        if !active {
            return;
        }
        let desired_path = self.image_path.clone();
        let desired = (
            desired_path.is_some(),
            self.folder
                .as_ref()
                .map(|folder| !folder.is_empty())
                .unwrap_or(false),
            self.document
                .as_ref()
                .map(|document| document.is_animated())
                .unwrap_or(false),
            self.animation_paused,
            self.slideshow_active,
            !self.deleted_files.is_empty(),
        );
        let (current, current_path) = {
            let state = cx.global::<AppState>();
            (
                (
                    state.has_image,
                    state.has_folder,
                    state.has_animation,
                    state.animation_paused,
                    state.active_slideshow,
                    state.has_undo,
                ),
                state.active_image_path.clone(),
            )
        };
        if active_id != Some(entity_id) || current != desired || current_path != desired_path {
            let state = cx.global_mut::<AppState>();
            state.active_main = Some(entity);
            state.active_image_path = desired_path;
            state.has_image = desired.0;
            state.has_folder = desired.1;
            state.has_animation = desired.2;
            state.animation_paused = desired.3;
            state.active_slideshow = desired.4;
            state.has_undo = desired.5;
            cx.set_menus(crate::app_menu::build(cx));
        }
    }

    fn refresh_file_info(&self, cx: &mut Context<Self>) {
        let (window, view) = {
            let state = app_state::state(cx);
            (state.info_window, state.info_view.clone())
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
        let mut info = self
            .image_path
            .as_deref()
            .map(FileInfo::from_path)
            .unwrap_or_default();
        if let Some(document) = &self.document {
            info.apply_document(document);
        }
        view.update(cx, |this, cx| this.set_info(info, cx));
    }

    fn apply_transform(&mut self, transform: ImageTransform, cx: &mut Context<Self>) {
        // Track the rotation that subsequent images inherit; mirror/flip are
        // per-image only. Rotating with no image loaded is a no-op, like qView.
        let next_rotation = match transform {
            ImageTransform::Rotate90 => Some((self.rotation + 90) % 360),
            ImageTransform::Rotate180 => Some((self.rotation + 180) % 360),
            ImageTransform::Rotate270 => Some((self.rotation + 270) % 360),
            ImageTransform::Mirror | ImageTransform::Flip => None,
        };
        let Some(document) = &self.document else {
            return;
        };
        match document.transformed(transform) {
            Ok(transformed) => {
                let rotation_changed = next_rotation.is_some_and(|rotation| {
                    let changed = rotation != self.rotation;
                    self.rotation = rotation;
                    changed
                });
                if rotation_changed {
                    // Cached neighbours were decoded with the old orientation.
                    self.clear_cache();
                }
                self.document = Some(transformed.clone());
                self.image_width = transformed.meta.width;
                self.image_height = transformed.meta.height;
                self.reset_animation(cx);
                if rotation_changed {
                    self.schedule_preload(cx);
                }
                self.view = ViewState::default();
                self.publish_menu_state(cx);
                self.refresh_file_info(cx);
                cx.notify();
            }
            Err(error) => crate::windows::open_alert(cx, error),
        }
    }

    fn schedule_recents_save(&mut self, cx: &mut Context<Self>) {
        self.recents_dirty = true;
        if self.recents_save_task.is_some() {
            return;
        }
        self.recents_save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.recents_save_task = None;
                if this.recents_dirty {
                    this.recents_dirty = false;
                    cx.global_mut::<AppState>().save();
                }
            });
        }));
    }

    fn cleanup_temporary_files(&mut self, keep: &std::path::Path) {
        let stale: Vec<PathBuf> = self
            .temporary_files
            .iter()
            .filter(|path| path.as_path() != keep)
            .cloned()
            .collect();
        for path in stale {
            self.temporary_files.remove(&path);
            let _ = std::fs::remove_file(path);
        }
    }

    pub fn open_temporary_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.stop_slideshow(cx);
        self.open_path(path, true, cx);
    }

    fn stop_animation(&mut self) {
        self.animation_task = None;
        self.animation_resampled = None;
        self.animation_frame = 0;
        self.animation_paused = false;
        self.animation_buffering = false;
        // `animation_speed` is intentionally kept: like qView's QMovie, the
        // speed carries over to the next animation.
    }

    fn reset_animation(&mut self, cx: &mut Context<Self>) {
        self.resampled = None;
        self.resample_generation = self.resample_generation.wrapping_add(1);
        self.stop_animation();
        self.refresh_animation_task(cx);
    }

    /// Cancel the running frame timer and restart it when playback is possible.
    /// A paused animation drops its task entirely instead of polling, so it
    /// costs nothing until it is resumed.
    fn refresh_animation_task(&mut self, cx: &mut Context<Self>) {
        self.animation_task = None;
        let playing = self
            .document
            .as_ref()
            .map(|document| document.is_animated())
            .unwrap_or(false)
            && !self.animation_paused
            && self.animation_speed > 0;
        if playing {
            self.start_animation_task(cx);
        }
    }

    fn start_animation_task(&mut self, cx: &mut Context<Self>) {
        if self.animation_task.is_some() {
            return;
        }
        self.animation_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let delay = this
                    .update(cx, |this, _cx| {
                        let document = this.document.as_ref()?;
                        if !document.is_animated() {
                            return None;
                        }
                        if this.animation_paused || this.animation_speed <= 0 {
                            return None;
                        }
                        let base = document
                            .delays
                            .get(this.animation_frame)
                            .copied()
                            .unwrap_or(100) as f64;
                        Some(Duration::from_millis(
                            ((base * 100.0 / this.animation_speed.max(1) as f64) as u64).max(10),
                        ))
                    })
                    .ok()
                    .flatten();
                let Some(delay) = delay else {
                    break;
                };
                cx.background_executor().timer(delay).await;

                // Lazy animations can decode slower than playback. Wait briefly
                // for the next frame instead of skipping it outright; give up
                // after 500 ms so a stuck decoder cannot stall the slideshow.
                let mut waited_ms = 0u32;
                loop {
                    let ready = this
                        .update(cx, |this, _cx| {
                            let Some(document) = &this.document else {
                                return true;
                            };
                            if !document.is_animated() || this.animation_paused {
                                return true;
                            }
                            let count = document.meta.frames.max(1) as usize;
                            let next = (this.animation_frame + 1) % count;
                            document.prefetch_frame(next);
                            document.frame_ready(next)
                        })
                        .unwrap_or(true);
                    if ready || waited_ms >= 500 {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(10))
                        .await;
                    waited_ms += 10;
                }

                let keep = this
                    .update(cx, |this, cx| {
                        let Some(document) = &this.document else {
                            return false;
                        };
                        if !document.is_animated() {
                            return false;
                        }
                        if !this.animation_paused {
                            let count = document.meta.frames.max(1) as usize;
                            this.animation_frame = (this.animation_frame + 1) % count;
                            this.animation_resampled = None;
                            // Ask the lazy decoder to run ahead of playback.
                            document.prefetch_frame(this.animation_frame);
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    fn toggle_animation_pause(&mut self, cx: &mut Context<Self>) {
        if self
            .document
            .as_ref()
            .map(|document| document.is_animated())
            .unwrap_or(false)
        {
            self.animation_paused = !self.animation_paused;
            self.refresh_animation_task(cx);
            self.publish_menu_state(cx);
            cx.notify();
        }
    }

    fn next_animation_frame(&mut self, cx: &mut Context<Self>) {
        let count = match self.document.as_ref() {
            Some(document) if document.is_animated() => document.meta.frames.max(1) as usize,
            _ => return,
        };
        self.animation_paused = true;
        self.animation_frame = (self.animation_frame + 1) % count;
        self.animation_resampled = None;
        self.refresh_animation_task(cx);
        self.publish_menu_state(cx);
        cx.notify();
    }

    fn set_animation_speed(&mut self, speed: i32, cx: &mut Context<Self>) {
        if self
            .document
            .as_ref()
            .map(|document| document.is_animated())
            .unwrap_or(false)
        {
            // qView allows 0 (frame timer stopped) up to 1000%.
            self.animation_speed = speed.clamp(0, 1000);
            self.refresh_animation_task(cx);
            cx.notify();
        }
    }

    fn save_frame_as(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.document.clone() else {
            return;
        };
        if !document.is_animated() {
            return;
        }
        let frame = self.animation_frame % document.meta.frames.max(1) as usize;
        let directory = crate::windows::dialog_directory(cx, self.image_path.as_deref());
        let stem = self
            .image_path
            .as_ref()
            .and_then(|path| path.file_stem().and_then(|stem| stem.to_str()))
            .unwrap_or("frame");
        let suggested = format!("{stem}-{frame}.png");
        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
        cx.spawn(async move |_this, cx| match receiver.await {
            Ok(Ok(Some(path))) => {
                cx.update(|cx| crate::windows::remember_dialog_directory(cx, &path));
                // Encoding a 4K frame takes long enough to be visible if it ran
                // on the UI thread; do it (and the write) on the executor.
                let task = cx.background_executor().spawn(async move {
                    let Some(png) = document.frame_png_bytes(frame) else {
                        return Err("Could not encode the current frame.".to_string());
                    };
                    std::fs::write(&path, png).map_err(|error| {
                        crate::i18n::tf("Could not save frame: {}", &[&error.to_string()])
                    })
                });
                if let Err(error) = task.await {
                    cx.update(|cx| crate::windows::open_alert(cx, error));
                }
            }
            Ok(Err(error)) => {
                cx.update(|cx| {
                    crate::windows::open_alert(
                        cx,
                        crate::i18n::tf("Could not open save dialog: {}", &[&error.to_string()]),
                    );
                });
            }
            _ => {}
        })
        .detach();
    }

    fn toggle_slideshow(&mut self, cx: &mut Context<Self>) {
        if self.slideshow_active {
            self.stop_slideshow(cx);
            return;
        }
        if self.image_path.is_none() {
            return;
        }
        self.slideshow_active = true;
        self.publish_menu_state(cx);
        self.slideshow_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let delay = this
                    .update(cx, |_this, cx| {
                        let seconds = app_state::state(cx).settings().slideshow_timer.max(0.1);
                        Some(Duration::from_secs_f64(seconds))
                    })
                    .ok()
                    .flatten();
                let Some(delay) = delay else {
                    break;
                };
                cx.background_executor().timer(delay).await;

                // Lazy animations can decode slower than playback. Wait briefly
                // for the next frame instead of skipping it outright; give up
                // after 500 ms so a stuck decoder cannot stall the slideshow.
                let mut waited_ms = 0u32;
                loop {
                    let ready = this
                        .update(cx, |this, _cx| {
                            let Some(document) = &this.document else {
                                return true;
                            };
                            if !document.is_animated() || this.animation_paused {
                                return true;
                            }
                            let count = document.meta.frames.max(1) as usize;
                            let next = (this.animation_frame + 1) % count;
                            document.prefetch_frame(next);
                            document.frame_ready(next)
                        })
                        .unwrap_or(true);
                    if ready || waited_ms >= 500 {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(10))
                        .await;
                    waited_ms += 10;
                }

                let keep = this
                    .update(cx, |this, cx| {
                        if !this.slideshow_active {
                            return false;
                        }
                        let reversed = app_state::state(cx).settings().slideshow_reversed;
                        this.step_file(if reversed { -1 } else { 1 }, cx);
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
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
        self.pending_geometry = Some(geometry);
        if self.geometry_save_task.is_some() {
            return;
        }
        self.geometry_save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.geometry_save_task = None;
                let Some(geometry) = this.pending_geometry.take() else {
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

    pub fn stop_slideshow_on_close(&mut self, cx: &mut Context<Self>) {
        if self.slideshow_active {
            self.stop_slideshow(cx);
        }
    }

    fn stop_slideshow(&mut self, cx: &mut Context<Self>) {
        self.slideshow_active = false;
        self.slideshow_task = None;
        self.publish_menu_state(cx);
        cx.notify();
    }

    fn current_render(&mut self) -> Option<Arc<RenderImage>> {
        let document = self.document.as_ref()?;
        // Frames are stored individually, so picking the current one is an
        // `Arc` clone with no pixel copy.
        self.animation_buffering = false;
        let frame = if document.is_animated() {
            let count = document.meta.frames.max(1) as usize;
            let index = self.animation_frame % count;
            self.animation_buffering = document.is_lazily_decoded() && !document.frame_ready(index);
            document
                .frame_image(index)
                .or_else(|| document.first_render())?
        } else {
            document.first_render()?
        };
        if document.is_animated() {
            // Animated frames are resampled one at a time, synchronously, at the
            // size the current zoom asks for. Frames are small enough that this
            // stays under a frame budget, and it keeps `filteringenabled`
            // consistent between stills and animations.
            let Some((width, height, smooth)) = self.resample_target else {
                return Some(frame);
            };
            let index = self.animation_frame % document.meta.frames.max(1) as usize;
            let key = ResampleKey {
                frame: index,
                width,
                height,
                smooth,
            };
            if self.animation_resampled.as_ref().map(|(cached, _)| *cached) == Some(key) {
                return self
                    .animation_resampled
                    .as_ref()
                    .map(|(_, image)| image.clone());
            }
            let resample = if smooth {
                crate::resample::Resample::Smooth
            } else {
                crate::resample::Resample::Nearest
            };
            // Resampling every tick is only worth it while shrinking; past a
            // pixel budget it would stutter the animation loop.
            let pixels = (width as u64).saturating_mul(height as u64);
            if pixels > ANIMATION_RESAMPLE_BUDGET {
                return Some(frame);
            }
            let resized = crate::resample::resize_render_image(&frame, width, height, resample, 1);
            if let Some(resized) = resized {
                self.animation_resampled = Some((key, resized.clone()));
                return Some(resized);
            }
            return Some(frame);
        }
        if let Some((_, image)) = self.resampled.clone() {
            return Some(image);
        }
        Some(frame)
    }

    /// Debounce resampling by 50ms, like qView's `expensiveScaleTimerNew`.
    fn schedule_resample(&mut self, scale_factor: f32, cx: &mut Context<Self>) {
        if self.resample_debounce.is_some() {
            return;
        }
        self.resample_debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.resample_debounce = None;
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
            self.document.as_ref().map(|document| {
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
        let zoom = self.view.scale;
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
            self.resampled = None;
            self.animation_resampled = None;
            self.resample_target = None;
            return;
        };
        let smooth = crate::resample::Resample::from_filtering_enabled(settings.filtering_enabled)
            == crate::resample::Resample::Smooth;
        // Magnifying with the smooth kernel would only double-blur what the GPU
        // already interpolates, so leave those to the GPU. Nearest resampling is
        // still worth it: it is what makes pixel art crisp past 100%.
        if width > image_width && height > image_height && smooth {
            self.resampled = None;
            self.animation_resampled = None;
            self.resample_target = None;
            return;
        }
        self.resample_target = Some((width, height, smooth));
        self.animation_resampled = None;
        if frame_count > 1 {
            // Animations resample per frame inside `current_render`.
            self.resampled = None;
            return;
        }
        let key = ResampleKey {
            frame: 0,
            width,
            height,
            smooth,
        };
        if self.resampled.as_ref().map(|(cached, _)| *cached) == Some(key) {
            return;
        }
        // Drop the stale texture so the viewer keeps drawing the original while
        // the new one is being produced.
        self.resampled = None;
        let Some(source) = self.current_render() else {
            return;
        };
        let frames = frame_count as usize;
        let resample = if smooth {
            crate::resample::Resample::Smooth
        } else {
            crate::resample::Resample::Nearest
        };
        self.resample_generation = self.resample_generation.wrapping_add(1);
        let generation = self.resample_generation;
        let task = cx.background_executor().spawn(async move {
            crate::resample::resize_render_image(&source, width, height, resample, frames)
        });
        self.resample_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.resample_generation != generation {
                    return;
                }
                this.resample_task = None;
                if let Some(image) = result {
                    this.resampled = Some((key, image));
                    cx.notify();
                }
            });
        }));
    }

    fn copy_current(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.document.clone() else {
            return;
        };
        let Some(path) = self.image_path.clone() else {
            return;
        };
        let frame = if document.is_animated() {
            self.animation_frame % document.meta.frames.max(1) as usize
        } else {
            0
        };
        // Put the path on the clipboard immediately so paste-as-file works
        // before the PNG finishes encoding; the bitmap is added afterwards.
        cx.write_to_clipboard(ClipboardItem {
            entries: clipboard_path_entries(&path),
        });

        // The generation counter keeps a late bitmap from clobbering a newer copy.
        self.clipboard_generation = self.clipboard_generation.wrapping_add(1);
        let generation = self.clipboard_generation;
        let task = cx
            .background_executor()
            .spawn(async move { document.frame_png_bytes(frame) });
        cx.spawn(async move |this, cx| {
            let png = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.clipboard_generation != generation {
                    return;
                }
                let Some(png) = png else {
                    return;
                };
                let mut entries = clipboard_path_entries(&path);
                entries.push(ClipboardEntry::Image(gpui_kit::Image::from_bytes(
                    gpui_kit::ImageFormat::Png,
                    png,
                )));
                cx.write_to_clipboard(ClipboardItem { entries });
            });
        })
        .detach();
    }

    fn paste_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let mut external_paths = Vec::new();
        let mut image_paths = Vec::new();
        let mut text_paths = Vec::new();
        let mut urls = Vec::new();

        for entry in item.entries {
            match entry {
                ClipboardEntry::ExternalPaths(external) => {
                    external_paths.extend(external.paths().iter().cloned());
                }
                ClipboardEntry::Image(image) => {
                    let extension = image.format.extension();
                    let path = std::env::temp_dir().join(format!(
                        "picviewer-clipboard-{}.{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|duration| duration.as_nanos())
                            .unwrap_or(0),
                        extension
                    ));
                    if std::fs::write(&path, &image.bytes).is_ok() {
                        image_paths.push(path);
                    }
                }
                ClipboardEntry::String(text) => {
                    let text = text.text.trim().to_string();
                    if text.is_empty() {
                        continue;
                    }
                    if text.starts_with("http://") || text.starts_with("https://") {
                        urls.push(text);
                    } else {
                        let candidate = PathBuf::from(&text);
                        if candidate.is_file() {
                            text_paths.push(candidate);
                        }
                    }
                }
            }
        }

        // A copied image normally carries both the original path and pixels.
        // Prefer the path so we do not open the same image twice.
        let paths = if !external_paths.is_empty() {
            external_paths
        } else if !image_paths.is_empty() {
            image_paths
        } else {
            text_paths
        };
        if !paths.is_empty() {
            self.open_dropped_files(paths, cx);
        }
        for url in urls {
            crate::windows::open_url(cx, url);
        }
    }

    pub fn open_dropped_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.stop_slideshow(cx);
        let settings = app_state::state(cx).settings().clone();
        let mut resolved = Vec::new();
        for path in paths {
            if path.is_dir() {
                if let Some(first) = Folder::scan_directory(&path, &settings)
                    .and_then(|folder| folder.entries().first().cloned())
                {
                    resolved.push(first);
                }
            } else {
                resolved.push(path);
            }
        }
        let mut paths = resolved.into_iter();
        if let Some(first) = paths.next() {
            self.open_path(first, true, cx);
        }
        for path in paths {
            crate::windows::open_main_window(cx, Some(path));
        }
    }

    fn open_url_dialog(&mut self, cx: &mut Context<Self>) {
        crate::windows::open_open_url_window(cx);
    }

    pub fn image_path_ref(&self) -> Option<&std::path::Path> {
        self.image_path.as_deref()
    }

    pub fn has_image(&self) -> bool {
        self.image_path.is_some()
    }

    pub fn preview_context_submenu(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.context_menu {
            menu.open_submenu = Some(index);
            cx.notify();
        }
    }

    pub fn open_context_menu_at(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        cx.global_mut::<AppState>().prefs.audit_recents();
        self.context_menu = Some(ContextMenuState {
            position,
            open_submenu: None,
        });
        cx.notify();
    }

    fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        self.context_menu = None;
        cx.notify();
    }

    fn toggle_full_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fullscreen = !window.is_fullscreen();
        window.toggle_fullscreen();
        cx.global_mut::<AppState>().fullscreen = fullscreen;
        cx.set_menus(crate::app_menu::build(cx));
        cx.notify();
    }

    fn open_with_entry(index: usize, name: &str, icon: Option<Arc<RenderImage>>) -> MenuEntry {
        let action: Box<dyn gpui_kit::Action> = match index {
            0 => Box::new(OpenWith0),
            1 => Box::new(OpenWith1),
            2 => Box::new(OpenWith2),
            3 => Box::new(OpenWith3),
            4 => Box::new(OpenWith4),
            5 => Box::new(OpenWith5),
            6 => Box::new(OpenWith6),
            _ => Box::new(OpenWith7),
        };
        MenuEntry {
            label: name.into(),
            icon: icon.is_none().then_some(icons::OPEN_IN_NEW),
            icon_image: icon,
            shortcut: None,
            enabled: true,
            separator: false,
            submenu: None,
            action: Some(action),
        }
    }

    fn context_menu_entries(&self, cx: &Context<Self>) -> Vec<MenuEntry> {
        let state = app_state::state(cx);
        let shortcuts = &state.prefs.shortcuts;
        let sc = |key: &str| -> Option<SharedString> {
            shortcuts
                .get(key)
                .and_then(|values| values.first())
                .map(|value| shortcuts::readable_shortcut(value))
                .filter(|value| !value.is_empty())
                .map(SharedString::from)
        };
        let has_image = self.has_image();
        let has_folder = self
            .folder
            .as_ref()
            .map(|folder| !folder.is_empty())
            .unwrap_or(false);
        let has_animation = self
            .document
            .as_ref()
            .map(|document| document.is_animated())
            .unwrap_or(false);
        let platform = crate::platform::current();
        let fullscreen = cx.global::<AppState>().fullscreen;
        let mut style_shortcuts = shortcuts.clone();

        let recent_entries = if state.prefs.options.save_recents && !state.prefs.recents.is_empty()
        {
            let mut entries = Vec::new();
            for (index, recent) in state.prefs.recents.iter().take(10).enumerate() {
                let action: Box<dyn gpui_kit::Action> = match index {
                    0 => Box::new(Recent1),
                    1 => Box::new(Recent2),
                    2 => Box::new(Recent3),
                    3 => Box::new(Recent4),
                    4 => Box::new(Recent5),
                    5 => Box::new(Recent6),
                    6 => Box::new(Recent7),
                    7 => Box::new(Recent8),
                    8 => Box::new(Recent9),
                    _ => Box::new(Recent10),
                };
                let icon = platform
                    .file_icon_rgba(std::path::Path::new(&recent.path))
                    .and_then(|(width, height, rgba)| {
                        crate::image_document::render_image_from_rgba(width, height, rgba)
                    });
                entries.push(MenuEntry {
                    label: recent.name.clone().into(),
                    icon: icon.is_none().then_some(icons::IMAGE),
                    icon_image: icon,
                    shortcut: None,
                    enabled: true,
                    separator: false,
                    submenu: None,
                    action: Some(action),
                });
            }
            entries.push(MenuEntry::separator());
            entries.push(MenuEntry::action("Clear Menu", ClearRecents).icon(icons::DELETE));
            entries
        } else {
            vec![
                MenuEntry {
                    label: "Empty".into(),
                    icon: None,
                    icon_image: None,
                    shortcut: None,
                    enabled: false,
                    separator: false,
                    submenu: None,
                    action: None,
                },
                MenuEntry::separator(),
                MenuEntry::action("Clear Menu", ClearRecents).icon(icons::DELETE),
            ]
        };

        let mut open_with = Vec::new();
        if has_image {
            let apps = platform.list_open_with_apps(
                self.image_path
                    .as_deref()
                    .unwrap_or(std::path::Path::new("")),
                Some(8),
            );
            for (index, app) in apps.iter().take(8).enumerate() {
                let icon = platform
                    .app_icon_rgba(&app.path)
                    .and_then(|(width, height, rgba)| {
                        crate::image_document::render_image_from_rgba(width, height, rgba)
                    });
                open_with.push(Self::open_with_entry(index, &app.name, icon));
            }
            if !open_with.is_empty() {
                open_with.push(MenuEntry::separator());
            }
        }
        open_with.push(
            MenuEntry::action("Other...", OpenWithOther)
                .icon(icons::OPEN_IN_NEW)
                .enabled(has_image),
        );

        let view_entries = vec![
            MenuEntry::action("Zoom In", ZoomIn)
                .icon(icons::ZOOM_IN)
                .shortcut(sc("zoomin").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::action("Zoom Out", ZoomOut)
                .icon(icons::ZOOM_OUT)
                .shortcut(sc("zoomout").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::action("Reset Zoom", ResetZoom)
                .shortcut(sc("resetzoom").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::action("Original Size", OriginalSize)
                .shortcut(sc("originalsize").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::separator(),
            MenuEntry::action("Rotate Right", RotateRight)
                .icon(icons::ROTATE_RIGHT)
                .shortcut(sc("rotateright").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::action("Rotate Left", RotateLeft)
                .icon(icons::ROTATE_LEFT)
                .shortcut(sc("rotateleft").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::separator(),
            MenuEntry::action("Mirror", Mirror)
                .shortcut(sc("mirror").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::action("Flip", Flip)
                .shortcut(sc("flip").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::separator(),
            MenuEntry::action(
                if fullscreen {
                    "Exit Full Screen"
                } else {
                    "Enter Full Screen"
                },
                ToggleFullScreen,
            )
            .icon(if fullscreen {
                icons::FULLSCREEN_EXIT
            } else {
                icons::FULLSCREEN
            }),
        ];

        let tools_entries = vec![
            MenuEntry::action("Save Frame As...", SaveFrameAs)
                .icon(icons::SAVE)
                .shortcut(sc("saveframeas").unwrap_or_default())
                .enabled(has_animation),
            MenuEntry::action(
                if self.animation_paused {
                    "Resume"
                } else {
                    "Pause"
                },
                Pause,
            )
            .icon(icons::PAUSE)
            .shortcut(sc("pause").unwrap_or_default())
            .enabled(has_animation),
            MenuEntry::action("Next Frame", NextFrame)
                .shortcut(sc("nextframe").unwrap_or_default())
                .enabled(has_animation),
            MenuEntry::separator(),
            MenuEntry::action("Decrease Speed", DecreaseSpeed)
                .shortcut(sc("decreasespeed").unwrap_or_default())
                .enabled(has_animation),
            MenuEntry::action("Reset Speed", ResetSpeed)
                .shortcut(sc("resetspeed").unwrap_or_default())
                .enabled(has_animation),
            MenuEntry::action("Increase Speed", IncreaseSpeed)
                .shortcut(sc("increasespeed").unwrap_or_default())
                .enabled(has_animation),
            MenuEntry::separator(),
            MenuEntry::action(
                if self.slideshow_active {
                    "Stop Slideshow"
                } else {
                    "Start Slideshow"
                },
                ToggleSlideshow,
            )
            .icon(icons::PLAY)
            .enabled(has_image),
            MenuEntry::action("Settings...", Settings)
                .icon(icons::SETTINGS)
                .shortcut(sc("options").unwrap_or_default()),
        ];

        let help_entries = vec![
            MenuEntry::action("About picViewerApp", About).icon(icons::INFO),
            MenuEntry::action("Welcome", Welcome).icon(icons::HELP_OUTLINE),
        ];

        // Prevents an unused-assignment warning if the shortcut table changes.
        let _ = &mut style_shortcuts;

        let mut entries = vec![
            MenuEntry::action("Open...", Open)
                .icon(icons::FOLDER_OPEN)
                .shortcut(sc("open").unwrap_or_default()),
            MenuEntry::action("Open URL...", OpenUrl)
                .icon(icons::LINK)
                .shortcut(sc("openurl").unwrap_or_default()),
        ];
        if state.prefs.options.save_recents {
            entries.push(MenuEntry::submenu("Open Recent", recent_entries).icon(icons::HISTORY));
        }
        entries.extend([
            MenuEntry::submenu("Open With", open_with)
                .icon(icons::OPEN_IN_NEW)
                .enabled(has_image),
            MenuEntry::action(platform.show_in_file_manager_label(), OpenContainingFolder)
                .icon(icons::FOLDER_OPEN)
                .enabled(has_image),
            MenuEntry::action("Show File Info", ShowFileInfo)
                .icon(icons::INFO)
                .shortcut(sc("showfileinfo").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::separator(),
            MenuEntry::action("Rename...", Rename)
                .icon(icons::EDIT)
                .shortcut(sc("rename").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::action(platform.move_to_trash_label(), MoveToTrash)
                .icon(icons::DELETE)
                .shortcut(sc("delete").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::separator(),
            MenuEntry::action("Next File", NextFile)
                .icon(icons::NEXT)
                .shortcut(sc("nextfile").unwrap_or_default())
                .enabled(has_folder),
            MenuEntry::action("Previous File", PreviousFile)
                .icon(icons::PREV)
                .shortcut(sc("previousfile").unwrap_or_default())
                .enabled(has_folder),
            MenuEntry::separator(),
            MenuEntry::submenu("View", view_entries).icon(icons::IMAGE),
            MenuEntry::submenu("Tools", tools_entries).icon(icons::TUNE),
            MenuEntry::submenu("Help", help_entries).icon(icons::HELP),
        ]);
        entries
    }

    fn window_title(&self, settings: &crate::settings::Settings) -> SharedString {
        if self.image_path.is_some() {
            let name = self.title_text.clone();
            let (position, count) = self
                .folder
                .as_ref()
                .map(|folder| (folder.index() + 1, folder.len()))
                .unwrap_or((1, 1));
            match settings.titlebar_mode {
                0 => crate::theme::APP_NAME.into(),
                1 => name,
                2 => format!("{position}/{count} - {name}").into(),
                3 => format!(
                    "{position}/{count} - {name} - {}x{} - {} - {}",
                    self.image_width,
                    self.image_height,
                    crate::dialogs::info::format_bytes(self.image_size_bytes),
                    crate::theme::APP_NAME
                )
                .into(),
                _ => crate::theme::APP_NAME.into(),
            }
        } else {
            crate::theme::APP_NAME.into()
        }
    }

    fn attach_actions(
        mut root: gpui_kit::Stateful<gpui_kit::Div>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        root = root
            .on_action(cx.listener(|this, _: &ReloadFile, _window, cx| {
                this.reload_file(cx);
            }))
            .on_action(cx.listener(|this, _: &RestoreFromTrash, _window, cx| {
                this.undo_delete(cx);
            }))
            .on_action(cx.listener(|this, _: &Copy, _window, cx| {
                this.copy_current(cx);
            }))
            .on_action(cx.listener(|this, _: &RotateRight, _window, cx| {
                this.apply_transform(ImageTransform::Rotate90, cx);
            }))
            .on_action(cx.listener(|this, _: &RotateLeft, _window, cx| {
                this.apply_transform(ImageTransform::Rotate270, cx);
            }))
            .on_action(cx.listener(|this, _: &Mirror, _window, cx| {
                this.apply_transform(ImageTransform::Mirror, cx);
            }))
            .on_action(cx.listener(|this, _: &Flip, _window, cx| {
                this.apply_transform(ImageTransform::Flip, cx);
            }))
            .on_action(cx.listener(|this, _: &Pause, _window, cx| {
                this.toggle_animation_pause(cx);
            }))
            .on_action(cx.listener(|this, _: &NextFrame, _window, cx| {
                this.next_animation_frame(cx);
            }))
            .on_action(cx.listener(|this, _: &DecreaseSpeed, _window, cx| {
                this.set_animation_speed(this.animation_speed - 25, cx);
            }))
            .on_action(cx.listener(|this, _: &ResetSpeed, _window, cx| {
                this.set_animation_speed(100, cx);
            }))
            .on_action(cx.listener(|this, _: &IncreaseSpeed, _window, cx| {
                this.set_animation_speed(this.animation_speed + 25, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSlideshow, _window, cx| {
                this.toggle_slideshow(cx);
            }))
            .on_action(cx.listener(|this, _: &SaveFrameAs, _window, cx| {
                this.save_frame_as(cx);
            }))
            .on_action(cx.listener(|this, _: &Paste, _window, cx| {
                this.paste_from_clipboard(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenContainingFolder, _window, _cx| {
                this.reveal_in_finder();
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, window, cx| {
                this.zoom_in(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, window, cx| {
                this.zoom_out(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ResetZoom, window, cx| {
                this.reset_zoom(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OriginalSize, window, cx| {
                this.original_size(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FirstFile, _window, cx| {
                this.stop_slideshow(cx);
                this.go_first(cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousFile, _window, cx| {
                this.stop_slideshow(cx);
                this.step_file(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &NextFile, _window, cx| {
                this.stop_slideshow(cx);
                this.step_file(1, cx);
            }))
            .on_action(cx.listener(|this, _: &LastFile, _window, cx| {
                this.stop_slideshow(cx);
                this.go_last(cx);
            }))
            .on_action(cx.listener(|this, _: &RandomFile, _window, cx| {
                this.stop_slideshow(cx);
                this.go_random(cx);
            }))
            .on_action(cx.listener(|this, _: &ShowFileInfo, _window, cx| {
                this.show_file_info(cx);
            }))
            .on_action(cx.listener(|this, _: &Rename, _window, cx| {
                this.rename_file(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenUrl, _window, cx| {
                this.open_url_dialog(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWithOther, _window, cx| {
                this.open_with(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith0, _window, cx| {
                this.open_with_index(0, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith1, _window, cx| {
                this.open_with_index(1, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith2, _window, cx| {
                this.open_with_index(2, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith3, _window, cx| {
                this.open_with_index(3, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith4, _window, cx| {
                this.open_with_index(4, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith5, _window, cx| {
                this.open_with_index(5, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith6, _window, cx| {
                this.open_with_index(6, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWith7, _window, cx| {
                this.open_with_index(7, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveToTrash, _window, cx| {
                this.delete_file(false, cx);
            }))
            .on_action(cx.listener(|this, _: &DeletePermanently, _window, cx| {
                this.delete_file(true, cx);
            }));
        root
    }
}

impl gpui_kit::Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.first_frame {
            self.first_frame = false;
            crate::ui::window::install_main_window_close(window, cx);
            window.focus(&self.focus_handle, cx);
        }
        if window.is_window_active() {
            self.publish_menu_state(cx);
        }

        let settings = app_state::state(cx).settings().clone();
        if window.is_window_active() && self.applied_hide_titlebar != Some(settings.hide_titlebar) {
            crate::platform::current().set_titlebar_hidden(settings.hide_titlebar);
            self.applied_hide_titlebar = Some(settings.hide_titlebar);
        }
        if window.is_window_active() && self.applied_represented != Some(self.image_path.clone()) {
            crate::platform::current().set_represented_file(self.image_path.as_deref());
            self.applied_represented = Some(self.image_path.clone());
        }
        let bounds = window.bounds();
        let key = (
            bounds.origin.x.as_f32(),
            bounds.origin.y.as_f32(),
            bounds.size.width.as_f32(),
            bounds.size.height.as_f32(),
        );
        if self.last_window_bounds != Some(key) {
            self.last_window_bounds = Some(key);
            self.schedule_geometry_save(bounds, cx);
        }

        let folder_sort_key = (
            settings.sort_mode,
            settings.sort_descending,
            settings.skip_hidden,
        );
        if self.folder_sort_key != Some(folder_sort_key) {
            self.folder_sort_key = Some(folder_sort_key);
            if let Some(path) = self.image_path.clone() {
                self.folder = Folder::scan(&path, &settings);
            }
            cx.global_mut::<AppState>().has_folder = self
                .folder
                .as_ref()
                .map(|folder| !folder.is_empty())
                .unwrap_or(false);
        }

        if self.color_mode != color_mode(cx) {
            self.color_mode = color_mode(cx);
            self.clear_cache();
            if let Some(path) = self.image_path.clone() {
                self.open_path(path, false, cx);
            }
        }

        if self.preload_mode != settings.preloading_mode {
            self.preload_mode = settings.preloading_mode;
            self.cache_budget = preload_budget(settings.preloading_mode);
            if self.cache_budget == 0 {
                self.clear_cache();
            } else {
                self.trim_cache();
            }
            if self.document.is_some() {
                self.schedule_preload(cx);
            }
        }

        if self.pending_window_resize {
            self.pending_window_resize = false;
            if !window.is_fullscreen() {
                let display_size = window
                    .display(cx)
                    .map(|display| display.visible_bounds().size)
                    .unwrap_or_else(|| window.viewport_size());
                if let Some(window_size) =
                    self.desired_window_size(&settings, window.scale_factor(), display_size)
                {
                    window.resize(window_size);
                }
            }
        }

        let viewport_size = window.viewport_size();
        if let Some((image_width, image_height)) = self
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
            self.view.update_fit(fit);
            self.view.clamp_pan(
                viewport_size.width.as_f32(),
                viewport_size.height.as_f32(),
                image_width,
                image_height,
            );
            // qView regenerates the scaled pixmap whenever the zoom changes;
            // debounce so dragging the window does not thrash the CPU.
            let zoom = self.view.scale;
            let scale_factor = window.scale_factor();
            let zoom_key = (zoom.to_bits(), scale_factor.to_bits());
            if self.last_resample_zoom != Some(zoom_key) {
                self.last_resample_zoom = Some(zoom_key);
                self.schedule_resample(scale_factor, cx);
            }
        }

        let palette = Palette::for_window(window);
        let background = settings.background_rgb();
        let foreground = if perceived_brightness(background) > 0.5 {
            0x000000
        } else {
            0xFFFFFF
        };
        if self.applied_dark_mode != Some(settings.force_dark_mode) {
            self.applied_dark_mode = Some(settings.force_dark_mode);
            crate::ui::window::set_dark_appearance(window, settings.force_dark_mode);
        }
        let title = self.window_title(&settings);
        window.set_window_title(&title);
        let fullscreen = window.is_fullscreen();
        if cx.global::<AppState>().fullscreen != fullscreen {
            cx.global_mut::<AppState>().fullscreen = fullscreen;
        }

        let mut root = div()
            .id("main-window")
            .relative()
            .size_full()
            .bg(rgb(background))
            .text_color(rgb(foreground))
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    self_focus(window, this, cx);
                    if event.click_count == 2 {
                        this.drag = None;
                        this.toggle_full_screen(window, cx);
                        return;
                    }
                    // qView's "Ctrl + drag to move window": the platform
                    // modifier (⌘ on macOS, Ctrl elsewhere) drags the whole
                    // window instead of panning the image.
                    let ctrl_drag = app_state::state(cx).settings().ctrl_drag_window
                        && (event.modifiers.platform || event.modifiers.control);
                    if ctrl_drag && !window.is_fullscreen() {
                        this.drag = None;
                        window.start_window_move();
                        return;
                    }
                    if this.document.is_some() {
                        this.drag = Some(DragState {
                            last: event.position,
                        });
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    this.reset_zoom(window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(gpui_kit::NavigationDirection::Back),
                cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                    this.step_file(-1, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(gpui_kit::NavigationDirection::Forward),
                cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                    this.step_file(1, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    self_focus(window, this, cx);
                    this.drag = None;
                    this.open_context_menu_at(event.position, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                let Some(drag) = this.drag else {
                    return;
                };
                if event.pressed_button != Some(MouseButton::Left) {
                    this.drag = None;
                    return;
                }
                let dx = event.position.x.as_f32() - drag.last.x.as_f32();
                let dy = event.position.y.as_f32() - drag.last.y.as_f32();
                if dx == 0.0 && dy == 0.0 {
                    return;
                }
                this.drag = Some(DragState {
                    last: event.position,
                });
                let Some((image_width, image_height)) = this
                    .document
                    .as_ref()
                    .map(|document| (document.meta.width as f32, document.meta.height as f32))
                else {
                    return;
                };
                let viewport = window.viewport_size();
                this.view.pan_by(
                    dx,
                    dy,
                    viewport.width.as_f32(),
                    viewport.height.as_f32(),
                    image_width,
                    image_height,
                );
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _window, _cx| {
                    this.drag = None;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _window, _cx| {
                    this.drag = None;
                }),
            )
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, window, cx| {
                this.handle_scroll(event, window, cx);
                cx.stop_propagation();
            }))
            .on_pinch(cx.listener(|this, event: &PinchEvent, window, cx| {
                let factor = (1.0 + event.delta).max(0.05);
                let cursor_zoom = app_state::state(cx).settings().cursor_zoom;
                let anchor =
                    cursor_zoom.then_some((event.position.x.as_f32(), event.position.y.as_f32()));
                let target = this.view.scale * factor;
                this.zoom_to_scale(target, anchor, window, cx);
                cx.stop_propagation();
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                this.open_dropped_files(paths.paths().to_vec(), cx);
            }))
            .on_key_down(
                cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.keystroke.key != "escape" {
                        return;
                    }
                    if this.context_menu.is_some() {
                        cx.stop_propagation();
                        this.close_context_menu(cx);
                    } else if window.is_fullscreen() {
                        cx.stop_propagation();
                        this.toggle_full_screen(window, cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleFullScreen, window, cx| {
                this.toggle_full_screen(window, cx);
            }));

        root = Self::attach_actions(root, cx);

        let mut viewport = div()
            .id("viewer-viewport")
            .relative()
            .size_full()
            .overflow_hidden();

        let render = self.current_render();
        if let (Some(document), Some(render)) = (&self.document, render) {
            let image_width = document.meta.width as f32;
            let image_height = document.meta.height as f32;
            let (display_width, display_height) = self.view.display_size(image_width, image_height);
            let (origin_x, origin_y) = self.view.origin(
                viewport_size.width.as_f32(),
                viewport_size.height.as_f32(),
                display_width,
                display_height,
            );
            viewport = viewport.child(
                div()
                    .absolute()
                    .left(px(origin_x))
                    .top(px(origin_y))
                    .w(px(display_width.max(1.0)))
                    .h(px(display_height.max(1.0)))
                    .child(
                        img(render)
                            .id("viewer-image")
                            .size_full()
                            .object_fit(ObjectFit::Fill),
                    ),
            );
        } else if let Some(error) = &self.image_error {
            viewport = viewport.child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .text_color(rgb(foreground))
                            .child(crate::i18n::t("Unable to open image")),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(0x9A9A9F))
                            .child(self.title_text.clone()),
                    )
                    .child(
                        div()
                            .max_w(px(460.))
                            .text_size(px(11.5))
                            .text_color(rgb(0x8A8A8F))
                            .child(error.clone()),
                    ),
            );
        } else if self.loading {
            viewport = viewport.child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .text_color(rgb(0x9A9A9F))
                    .child(crate::i18n::t("Loading…")),
            );
        }

        let mut root = root.child(viewport);

        if self.animation_buffering {
            root = root.child(
                div()
                    .absolute()
                    .top(px(8.))
                    .right(px(8.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .bg(gpui_kit::rgba(0x000000AA))
                    .text_size(px(11.))
                    .text_color(rgb(0xFFFFFF))
                    .child(crate::i18n::t("Buffering…")),
            );
        }

        if self.slideshow_active {
            root = root.child(
                div()
                    .absolute()
                    .bottom(px(10.))
                    .right(px(10.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .bg(gpui_kit::rgba(0x000000AA))
                    .text_size(px(11.))
                    .text_color(rgb(0xFFFFFF))
                    .child(crate::i18n::t("Slideshow running")),
            );
        }

        if fullscreen && settings.fullscreen_details {
            root = root.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .w_full()
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui_kit::rgba(0x00000099))
                    .text_size(px(13.))
                    .text_color(rgb(0xFFFFFF))
                    .child(title.clone()),
            );
        }

        let mut overlays: Vec<AnyElement> = Vec::new();
        if let Some(menu_state) = self.context_menu {
            let mut entries = self.context_menu_entries(cx);
            crate::i18n::translate_entries(&mut entries);

            let close: MenuClose<Self> = Rc::new(|this, _window, cx| {
                this.close_context_menu(cx);
            });
            let hover: MenuHover<Self> = Rc::new(|this, index, _window, cx| {
                if let Some(menu) = &mut this.context_menu {
                    menu.open_submenu = index;
                }
                cx.notify();
            });
            let select: MenuSelect<Self> = Rc::new(|this, action, window, cx| {
                this.context_menu = None;
                window.dispatch_action(action, cx);
                cx.notify();
            });

            let close_for_backdrop = close.clone();
            overlays.push(menu::backdrop(cx, close_for_backdrop, 90));
            overlays.push(menu::context_menu(
                cx,
                entries,
                menu_state.position,
                menu_state.open_submenu,
                window.viewport_size().width,
                palette,
                hover,
                select,
                close,
            ));
        }

        root.children(overlays)
    }
}

fn self_focus(window: &mut Window, this: &MainWindow, cx: &mut Context<MainWindow>) {
    if !this.focus_handle.is_focused(window) {
        window.focus(&this.focus_handle, cx);
    }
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

fn perceived_brightness(color: u32) -> f32 {
    let r = ((color >> 16) & 0xFF) as f32;
    let g = ((color >> 8) & 0xFF) as f32;
    let b = (color & 0xFF) as f32;
    (r * 0.299 + g * 0.587 + b * 0.114) / 255.0
}

impl Drop for MainWindow {
    fn drop(&mut self) {
        for path in self.temporary_files.drain() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Clipboard entries that let other applications paste the file itself.
fn clipboard_path_entries(path: &std::path::Path) -> Vec<ClipboardEntry> {
    vec![
        ClipboardEntry::ExternalPaths(ExternalPaths(smallvec::smallvec![path.to_path_buf()])),
        ClipboardEntry::String(ClipboardString::new(path.display().to_string())),
    ]
}

fn is_temporary_image(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.starts_with("picviewer-url-") || name.starts_with("picviewer-clipboard-"))
        .unwrap_or(false)
}
