use super::{
    LoadPurpose, MainWindow, ResampleKey, color_mode, preload_budget, release_document_images,
};
use crate::action_scope::ActionClass;
use crate::app_state;
use crate::errors::{ImageError, ImageErrorKind};
use crate::frame_bridge::{GpuFrame, gpu};
use crate::image_document::{DocumentOrigin, ImageDocument, ImageOrientation, MemorySource};
use gpui_kit::{Context, Priority, RenderImage, Window};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// Display-sized texture built before its document is swapped in, so the
/// previous image stays on screen until the new one is ready to paint.
pub(super) struct Prescaled {
    pub(super) key: ResampleKey,
    pub(super) target: (u32, u32, bool),
    pub(super) zoom: (u32, u32),
    pub(super) image: Arc<RenderImage>,
}

/// What [`MainWindow::first_frame_plan`] decided to build ahead of install.
#[derive(Clone, Copy)]
pub(super) struct FirstFramePlan {
    pub(super) key: ResampleKey,
    pub(super) target: (u32, u32, bool),
    pub(super) zoom: (u32, u32),
}

impl MainWindow {
    /// Synchronously load an image for the headless snapshot example, where
    /// the first render must already have the picture installed.
    #[cfg(feature = "snapshot")]
    pub fn set_image(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let path = self.prepare_open(path, true, cx);
        let token = self.session.load.token();
        let mode = color_mode(cx);
        let rotation = self.session.rotation;
        let result =
            ImageDocument::load_with(&path, mode).and_then(|document| document.rotated(rotation));
        self.finish_load(path, token, rotation, result, cx);
    }

    pub(super) fn prepare_open(
        &mut self,
        path: PathBuf,
        rescan_folder: bool,
        cx: &mut Context<Self>,
    ) -> PathBuf {
        // Make the path absolute without resolving symlinks: deleting or
        // renaming must affect the link the user opened, not its target, and
        // folder navigation must stay in the link's directory (like qView).
        let path = std::path::absolute(&path).unwrap_or(path);
        // Cleared here; the real value is sampled off the UI thread once the
        // load starts (`start_load` and the cached-document check, while the
        // slideshow fast path reuses the folder scan's flag): probing a network
        // path could block on an asleep share, and the error page reads this
        // flag instead of probing during render.
        self.session.load_on_network = false;
        let settings = app_state::state(cx).settings().clone();
        // qView keeps the loaded pixmap on screen while the next file decodes
        // (`waitingOnLoad`); the title, dimensions and view state only change
        // once the new document is installed. Do the same here: only clear the
        // viewer when it has nothing to show in the first place.
        // A reload of the same file keeps its per-image orientation (mirror);
        // opening another file starts unmirrored with only the inherited
        // rotation.
        let same_file =
            self.session.document.is_some() && self.session.file_path() == Some(path.as_path());
        // Review preview rotations are temporary: opening another file while
        // culling is active (outside culling's own navigation, which resets
        // them beforehand) must start upright instead of inheriting them. The
        // review baseline belongs to the image that was being reviewed, so it
        // is reset too: exiting review must not apply that image's baseline to
        // the file that replaced it.
        if self.culling.active && !same_file {
            self.session.rotation = 0;
            self.session.orientation = ImageOrientation::default();
            self.culling.reset_preview_baseline();
        }
        self.session.same_file_reload = same_file;
        self.session.pending_path = Some(path.clone());
        // A cache lease from a superseded open must not attach to this load.
        self.service.discard_pending_pin();
        self.session.reset_proxy();
        // A prescale for the previous image must not land after this load.
        self.session.prescale_task = None;
        self.session.pending_transforms.clear();
        self.session.transform_task = None;
        self.set_proxy_backup(None, None, cx);
        if self.session.document.is_none() {
            self.session.origin = Some(DocumentOrigin::File(path.clone()));
            self.session.title_text = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(crate::theme::APP_DISPLAY_NAME)
                .to_string()
                .into();
            self.session.image_width = 0;
            self.session.image_height = 0;
            self.session.image_size_bytes = 0;
            self.viewport.reset_view();
        }
        self.session.image_error = None;
        self.stop_animation(cx);
        self.viewport.drag = None;
        self.chrome.pending_window_resize = false;
        self.session.load_task = None;
        self.session.begin_load();

        self.request_folder_scan(&path, rescan_folder, cx);
        self.service.preload_mode = settings.preloading_mode;
        self.service.cache_budget = preload_budget(settings.preloading_mode);
        if self.service.cache_budget == 0 {
            self.service.clear_cache();
        } else {
            self.trim_cache();
        }

        self.publish_menu_state(cx);
        cx.notify();
        path
    }

    /// React to settings that need an action, not just a repaint.
    ///
    /// Called by the Settings dialog after Apply/OK. Rendering only reads
    /// settings; it must not start rescans or reopen documents.
    pub(crate) fn apply_settings_changes(&mut self, cx: &mut Context<Self>) {
        let settings = app_state::state(cx).settings().clone();
        // Filtering/scaling settings can change the display-sized texture even
        // if the zoom did not move; let render schedule a fresh resample.
        self.resample.last_zoom = None;

        if self.color_mode != color_mode(cx) {
            self.color_mode = color_mode(cx);
            self.service.clear_cache();
            // Memory images do not keep their compressed bytes, so a color
            // mode change only refreshes file-backed documents.
            if let Some(path) = self.session.file_path_owned() {
                self.open_path(path, false, cx);
            }
        }

        if self.service.preload_mode != settings.preloading_mode {
            self.service.preload_mode = settings.preloading_mode;
            self.service.cache_budget = preload_budget(settings.preloading_mode);
            if self.service.cache_budget == 0 {
                self.service.clear_cache();
            } else {
                self.trim_cache();
            }
            if self.session.document.is_some() {
                self.schedule_preload(cx);
            }
        }

        let folder_settings_changed = self.session.folder_scan.key.as_ref().is_none_or(|key| {
            key.sort_mode != settings.sort_mode
                || key.sort_descending != settings.sort_descending
                || key.skip_hidden != settings.skip_hidden
                || key.mime_detection != settings.allow_mime_content_detection
        });
        if folder_settings_changed && let Some(path) = self.session.file_path_owned() {
            self.request_folder_scan(&path, true, cx);
        }
    }

    /// Open the separate crop window for the current still image.
    pub(super) fn start_crop(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.action_allowed(ActionClass::Document) {
            return;
        }
        let Some(document) = &self.session.document else {
            return;
        };
        if document.is_animated() || document.is_lazily_decoded() {
            crate::windows::open_alert(
                cx,
                crate::i18n::t("Crop isn't available for animations").to_string(),
            );
            return;
        }
        let document = document.clone();
        let token = self.session.load.token();
        let orientation = self.session.orientation;
        let main = cx.entity().downgrade();
        crate::windows::open_crop_window(
            cx,
            main,
            document,
            token,
            orientation,
            window.scale_factor(),
        );
    }

    /// Show a file the crop window just wrote. Its pixels already include the
    /// inherited rotation, so the viewer's rotation is cleared to keep later
    /// loads from rotating the baked file a second time.
    pub(crate) fn open_baked_crop(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.session.rotation = 0;
        self.session.orientation = ImageOrientation::default();
        self.open_path(path, true, cx);
    }

    pub(super) fn open_path(&mut self, path: PathBuf, rescan_folder: bool, cx: &mut Context<Self>) {
        let path = self.prepare_open(path, rescan_folder, cx);
        let token = self.session.load.token();
        // The folder scan already sampled whether this directory is remote.
        // Reuse it whenever the folder still covers the opened path so the
        // platform probe runs once per folder rather than once per load.
        let folder_network = self
            .session
            .folder
            .as_ref()
            .filter(|folder| path.parent() == Some(folder.dir.as_path()))
            .map(|folder| folder.is_network());

        let rotation = self.session.rotation;
        let mode = color_mode(cx);
        if let Some(document) = self.service.take_cached(&path, rotation, mode) {
            let expected_size = document.meta.file_size;
            let expected_modified = document.meta.modified;
            // A slideshow tick has to land on a fixed beat. Re-validating a
            // cached file through the background executor costs a hop whose
            // length depends on what else is queued, and that delay is added
            // straight to the moment the new title appears — which is what
            // makes the counter look like it speeds up and stalls. On a local
            // volume the stat is microseconds, so run it inline; network shares
            // keep the asynchronous check, where a stat can block for seconds.
            if self.playback.active {
                // A slideshow step stays inside the current folder, so reuse
                // the flag its scan already sampled on the worker thread
                // instead of probing the path on the UI thread. No matching
                // folder falls through to the asynchronous check below.
                if let Some(network) = folder_network {
                    self.session.load_on_network = network;
                    if !network {
                        if file_matches(&path, expected_size, expected_modified) {
                            self.finish_load(path, token, rotation, Ok(document), cx);
                        } else {
                            self.service.discard_pending_entry();
                            self.start_load(path, token, rotation, Some(false), cx);
                        }
                        return;
                    }
                }
            }
            let background_path = path.clone();
            // The cache is keyed by path, so a file could have been replaced
            // since it was decoded. Check size and mtime — and the network
            // location, so the error page never probes on render — off the UI
            // thread before using it.
            cx.spawn(async move |this, cx| {
                let (unchanged, on_network) = cx
                    .background_executor()
                    .spawn(async move {
                        let on_network = match folder_network {
                            Some(network) => network,
                            None => crate::platform::current().is_network_path(&background_path),
                        };
                        (
                            file_matches(&background_path, expected_size, expected_modified),
                            on_network,
                        )
                    })
                    .await;
                this.update(cx, |this, cx| {
                    if this.session.load.token() != token {
                        return;
                    }
                    this.session.load_on_network = on_network;
                    if unchanged {
                        this.finish_load(path, token, rotation, Ok(document), cx);
                    } else {
                        this.service.discard_pending_entry();
                        this.start_load(path, token, rotation, Some(on_network), cx);
                    }
                })
                .ok();
            })
            .detach();
            return;
        }

        self.start_load(path, token, rotation, folder_network, cx);
    }

    /// Decode an image that has no file backing (clipboard or downloaded
    /// bytes) and show it. `name` is only a display name and format hint.
    pub fn open_memory(
        &mut self,
        name: String,
        bytes: Vec<u8>,
        source: MemorySource,
        cx: &mut Context<Self>,
    ) {
        // A memory image cannot carry the review preview state: drop the
        // preview rotation and the baseline of the file it replaces so leaving
        // review later neither restores that file's orientation nor inherits
        // it here.
        if self.culling.active {
            self.session.rotation = 0;
            self.session.orientation = ImageOrientation::default();
            self.culling.reset_preview_baseline();
        }
        self.session.pending_path = None;
        self.session.load_on_network = false;
        self.session.prescale_task = None;
        self.session.pending_transforms.clear();
        self.session.transform_task = None;
        self.service.discard_pending_pin();
        self.session.reset_proxy();
        self.session.same_file_reload = false;
        self.session.pending_orientation = ImageOrientation::default();
        self.session.origin = Some(DocumentOrigin::Memory {
            name: name.clone(),
            source,
        });
        if self.session.document.is_none() {
            self.session.title_text = name.clone().into();
            self.session.image_width = 0;
            self.session.image_height = 0;
            self.session.image_size_bytes = 0;
            self.viewport.reset_view();
        }
        self.session.image_error = None;
        self.stop_animation(cx);
        let token = self.session.begin_load();
        let mode = color_mode(cx);
        let path_hint = PathBuf::from(&name);
        let task = cx.background_executor().spawn(async move {
            ImageDocument::load_from_bytes_with_source(&path_hint, &bytes, mode, source)
        });
        self.session.load_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.session.load.token() != token {
                    return;
                }
                match result {
                    Ok(document) => this.install_document(document, cx),
                    Err(error) => this.install_error(error, cx),
                }
            })
            .ok();
        }));
        self.publish_menu_state(cx);
        cx.notify();
    }

    /// Start a foreground decode and install it when the token is still current.
    ///
    /// `known_network` is the folder scan's already-sampled answer when it
    /// covers `path`; only an unknown location spawns the background probe.
    fn start_load(
        &mut self,
        path: PathBuf,
        token: u64,
        rotation: u16,
        known_network: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        let mode = color_mode(cx);
        let current = self.session.file_path_owned();
        let Some(receiver) = self.service.start_load_job(
            path.clone(),
            rotation,
            mode,
            None,
            LoadPurpose::Open,
            current,
            cx,
        ) else {
            return;
        };
        if let Some(on_network) = known_network {
            self.session.load_on_network = on_network;
        } else {
            // Sample the network location off the UI thread, but do not make
            // the decode result wait for it: a probe that blocks on an asleep
            // share must neither stall the window nor delay showing the image
            // or error page. The flag is filled in when the probe lands, as
            // long as this load still owns the session and the path.
            let probe_path = path.clone();
            let probed_path = probe_path.clone();
            let network_probe = cx
                .background_executor()
                .spawn(async move { crate::platform::current().is_network_path(&probe_path) });
            cx.spawn(async move |this, cx| {
                let on_network = network_probe.await;
                this.update(cx, |this, cx| {
                    this.apply_network_probe(token, &probed_path, on_network, cx);
                })
                .ok();
            })
            .detach();
        }
        self.session.load_task = Some(cx.spawn(async move |this, cx| {
            let result = receiver.await.unwrap_or_else(|_| {
                Err(ImageError::new(
                    ImageErrorKind::Cancelled,
                    "image load was cancelled",
                ))
            });
            this.update(cx, |this, cx| {
                if this.session.load.token() == token {
                    this.finish_load(path, token, rotation, result, cx);
                }
            })
            .ok();
        }));
    }

    /// Record a network-path probe result once its worker finishes. A stale
    /// probe (the session has moved on to a newer load, or no longer owns
    /// `path`) is ignored. When the flag changes, a single-file sidebar
    /// follows it, and if the error page is already up it repaints so its
    /// summary switches to the share-specific guidance the flag selects.
    pub(super) fn apply_network_probe(
        &mut self,
        token: u64,
        path: &Path,
        on_network: bool,
        cx: &mut Context<Self>,
    ) {
        if self.session.load.token() != token {
            return;
        }
        // The session still owns `path` while the load is in flight, after it
        // failed (the error page adopted it) and after it succeeded. A cleared
        // viewer owns no path, so a probe landing after "clear" is ignored.
        let owns_path = self.session.pending_path.as_deref() == Some(path)
            || self.session.file_path() == Some(path);
        if !owns_path || self.session.load_on_network == on_network {
            return;
        }
        self.session.load_on_network = on_network;
        // Without a folder the sidebar falls back to this flag to skip its
        // periodic mtime checks; keep it in sync when the probe lands late.
        if self
            .session
            .folder
            .as_ref()
            .is_none_or(|folder| folder.is_empty())
        {
            self.sidebar.set_network(on_network);
        }
        if self.session.image_error.is_some() {
            cx.notify();
        }
    }

    pub(super) fn finish_load(
        &mut self,
        path: PathBuf,
        token: u64,
        decoded_rotation: u16,
        result: Result<ImageDocument, ImageError>,
        cx: &mut Context<Self>,
    ) {
        if token != self.session.load.token()
            || self.session.pending_path.as_deref() != Some(path.as_path())
        {
            return;
        }
        // `loading` stays set until the document is committed: the prescale
        // step may run first, and the viewer must not fall through to the guide
        // page while the first image is being sized.
        let same_file_reload = std::mem::take(&mut self.session.same_file_reload);
        match result {
            Ok(document) => {
                // The user may have rotated while the background load ran; the
                // document was decoded with `decoded_rotation`, so apply the
                // difference before installing it.
                let delta = (self.session.rotation + 360 - decoded_rotation % 360) % 360;
                let loaded_rotation = self.session.rotation;
                let target = load_target_orientation(
                    same_file_reload,
                    self.session.orientation,
                    loaded_rotation,
                );
                let adjustment = target.delta_from_rotation(loaded_rotation);
                // The cached pixels no longer match the displayed orientation;
                // commit will insert the transformed document as a fresh entry.
                if delta != 0 || !orientation_matches_rotation_key(target, loaded_rotation) {
                    self.service.discard_pending_pin();
                }
                let document = match document.rotated(delta).and_then(|document| {
                    if adjustment.is_identity() {
                        Ok(document)
                    } else {
                        adjustment.apply(document)
                    }
                }) {
                    Ok(document) => document,
                    Err(error) => {
                        self.install_error(error, cx);
                        return;
                    }
                };
                self.session.pending_orientation = target;
                self.install_document(document, cx);
            }
            Err(error) => self.install_error(error, cx),
        }
    }

    /// Forget the display-sized texture of the document being replaced.
    ///
    /// The generation bump discards a background scale still in flight for the
    /// old document; `awaiting_first` must go with it so the next document does
    /// not inherit a loading state it never entered.
    pub(super) fn reset_display_texture(&mut self, cx: &mut Context<Self>) {
        self.resample.target = None;
        self.resample.last_zoom = None;
        self.resample.awaiting_first = false;
        self.resample.generation = self.resample.generation.wrapping_add(1);
        self.resample.task = None;
        self.resample.debounce = None;
        self.resample.set_resampled(None, cx);
    }

    /// Install a decoded document, building its display-sized texture first
    /// when the window geometry is known.
    ///
    /// The resize is the step that used to block the render thread for ~90 ms
    /// on a large photo. Running it before the swap keeps the previous image on
    /// screen until the new one can be painted at the right size; if the window
    /// changed meanwhile the texture is dropped and the first render rebuilds
    /// it in the background behind the loading state.
    fn install_document(&mut self, document: ImageDocument, cx: &mut Context<Self>) {
        self.session.begin_install();
        let Some(plan) = self.first_frame_plan(&document, cx) else {
            self.commit_document(document, None, cx);
            return;
        };
        let Some(source) = document.first_render().map(|frame| gpu(&frame)) else {
            self.commit_document(document, None, cx);
            return;
        };
        let token = self.session.load.token();
        let (width, height, smooth) = plan.target;
        let resample = if smooth {
            crate::resample::Resample::Smooth
        } else {
            crate::resample::Resample::Nearest
        };
        let started = Instant::now();
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::High, async move {
                let source = GpuFrame::new(source);
                let result = crate::resample::resize_frame_image(&source, width, height, resample)
                    .map(|frame| gpu(&frame));
                crate::log_debug!(
                    "prescale to {}x{} took {:?}",
                    width,
                    height,
                    started.elapsed()
                );
                result
            });
        self.session.prescale_task = Some(cx.spawn(async move |this, cx| {
            let image = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.session.load.token() != token {
                    return;
                }
                this.session.prescale_task = None;
                // Only reuse the texture when the fit still matches; otherwise
                // the first render rebuilds it in the background.
                let prescaled = image.and_then(|image| {
                    let zoom =
                        this.current_fit_key(document.meta.width, document.meta.height, cx)?;
                    (zoom == plan.zoom).then_some(Prescaled {
                        key: plan.key,
                        target: plan.target,
                        zoom: plan.zoom,
                        image,
                    })
                });
                this.commit_document(document, prescaled, cx);
            });
        }));
    }

    /// Fit key the next render will compute for a document of this size.
    fn current_fit_key(&self, width: u32, height: u32, cx: &Context<Self>) -> Option<(u32, u32)> {
        let (view_width, view_height) = self.chrome.last_viewport_size?;
        let scale_factor = self.chrome.last_scale_factor;
        let settings = app_state::state(cx).settings();
        let fit = crate::viewport::fit_scale(
            view_width,
            view_height,
            width as f32,
            height as f32,
            settings.crop_mode,
            settings.past_actual_size_enabled,
            scale_factor,
        );
        Some((fit.to_bits(), scale_factor.to_bits()))
    }

    /// Display-sized texture to build before installing `document`, if the
    /// current window geometry allows it.
    fn first_frame_plan(
        &self,
        document: &ImageDocument,
        cx: &Context<Self>,
    ) -> Option<FirstFramePlan> {
        // Animations pre-resample frames on their own path, and a window that
        // is about to resize would make the texture stale immediately.
        if document.meta.frames > 1 || self.should_resize_window(cx) {
            return None;
        }
        let zoom = self.current_fit_key(document.meta.width, document.meta.height, cx)?;
        self.frame_plan_for(document, f32::from_bits(zoom.0), f32::from_bits(zoom.1), cx)
    }

    /// Display-sized texture plan for `document` at an explicit zoom. Shared by
    /// the load path (fit zoom) and proxy upgrades/downgrades (current zoom).
    pub(super) fn frame_plan_for(
        &self,
        document: &ImageDocument,
        zoom: f32,
        scale_factor: f32,
        cx: &Context<Self>,
    ) -> Option<FirstFramePlan> {
        let settings = app_state::state(cx).settings();
        let (width, height) = crate::resample::target_size(
            document.meta.width,
            document.meta.height,
            (
                document.meta.width as f32 * zoom * scale_factor,
                document.meta.height as f32 * zoom * scale_factor,
            ),
            settings.scaling_enabled,
            settings.scaling_two_enabled,
            zoom,
        )?;
        let smooth = crate::resample::Resample::from_filtering_enabled(settings.filtering_enabled)
            == crate::resample::Resample::Smooth;
        // Magnifying with the smooth kernel only double-blurs what the GPU
        // already interpolates; the first render skips it for the same reason.
        if width > document.meta.width && height > document.meta.height && smooth {
            return None;
        }
        Some(FirstFramePlan {
            key: ResampleKey {
                frame: 0,
                width,
                height,
                smooth,
            },
            target: (width, height, smooth),
            zoom: (zoom.to_bits(), scale_factor.to_bits()),
        })
    }

    /// Install a display-sized texture prepared off the render thread. The
    /// document's own full-resolution frames were never painted, so their
    /// atlas entries are released here; the next frame draws the texture.
    pub(super) fn apply_prescaled(&mut self, prescaled: Prescaled, cx: &mut Context<Self>) {
        self.resample.prescaled_installs = self.resample.prescaled_installs.wrapping_add(1);
        self.resample.target = Some(prescaled.target);
        self.resample
            .resampled
            .replace(Some((prescaled.key, prescaled.image)), cx);
        self.resample.last_zoom = Some(prescaled.zoom);
        self.resample.awaiting_first = false;
        self.release_displayed_document_images(cx);
    }

    /// Swap the displayed document, returning the previous one's atlas
    /// entries to the sprite atlas.
    pub(super) fn set_displayed_document(
        &mut self,
        document: ImageDocument,
        cx: &mut Context<Self>,
    ) {
        self.session.document_generation = self.session.document_generation.wrapping_add(1);
        if let Some(previous) = self.session.document.replace(document) {
            release_document_images(&previous, cx);
        }
    }

    /// Remove the displayed document and release its atlas entries.
    pub(super) fn clear_displayed_document(&mut self, cx: &mut Context<Self>) {
        self.session.document_generation = self.session.document_generation.wrapping_add(1);
        if let Some(previous) = self.session.document.take() {
            release_document_images(&previous, cx);
        }
    }

    /// The display-sized texture replaced the document's own frames; release
    /// whatever the document still holds in the atlas.
    pub(super) fn release_displayed_document_images(&self, cx: &mut Context<Self>) {
        if let Some(document) = self.session.document.as_ref() {
            release_document_images(document, cx);
        }
    }

    /// Tear down the displayed document, proxy backup and display texture.
    /// Callers own the origin/title/error fields that distinguish the
    /// no-image and failed-load screens.
    pub(super) fn teardown_displayed_document(&mut self, cx: &mut Context<Self>) {
        self.clear_displayed_document(cx);
        self.set_proxy_backup(None, None, cx);
        self.service.clear_current_and_backup();
        self.reset_display_texture(cx);
        self.stop_animation(cx);
        self.viewport.drag = None;
        self.chrome.pending_window_resize = false;
    }

    fn commit_document(
        &mut self,
        document: ImageDocument,
        prescaled: Option<Prescaled>,
        cx: &mut Context<Self>,
    ) {
        // Loaders apply the persisted rotation before handing the document over
        // (see `open_path` / `set_image`), so no pixel work happens here.
        let settings = app_state::state(cx).settings().clone();
        let origin = document.origin.clone();
        self.session.pending_path = None;
        self.service.cache_budget = preload_budget(settings.preloading_mode);
        self.service.preload_mode = settings.preloading_mode;
        self.session.origin = Some(origin.clone());
        self.auto_reload.set_file_for_origin(
            &origin,
            document.meta.file_size,
            document.meta.modified,
        );
        self.session.title_text = document.name.clone().into();
        self.session.image_width = document.meta.width;
        self.session.image_height = document.meta.height;
        self.session.image_size_bytes = document.meta.file_size;
        self.session.image_error = None;
        self.session.orientation = self.session.pending_orientation;
        self.set_displayed_document(document.clone(), cx);
        let pin = self.service.take_pending_pin().or_else(|| {
            // Mirror/flip and net rotations that differ from the inherited
            // rotation counter are per-image; caching them under the
            // rotation-only key would show the wrong orientation to the next
            // open.
            if self.playback.active
                || !orientation_matches_rotation_key(
                    self.session.orientation,
                    self.session.rotation,
                )
            {
                None
            } else {
                self.service
                    .insert_current_cache(&document, self.session.rotation)
            }
        });
        self.service.set_current_document(&document, pin);
        // Clear animation state first: reset_animation drops the display-sized
        // texture too, so it must run before the freshly prepared prescale is
        // installed — otherwise it clears the new texture straight away and the
        // viewer falls back to painting (and uploading) the full-resolution
        // frame until the background resize catches up.
        self.reset_animation(cx);
        // The display-sized texture and its target belonged to the previous
        // document. The first render starts a background resize (the viewer
        // shows its loading state until the texture lands).
        self.reset_display_texture(cx);
        if let Some(prescaled) = prescaled {
            // Built while the previous document was still on screen, so the
            // swap below paints the new image directly instead of a loading
            // gap. The full-resolution frames were never painted.
            self.apply_prescaled(prescaled, cx);
            debug_assert!(
                self.resample.resampled.image().is_some(),
                "prescaled display texture must survive the commit"
            );
        } else {
            // No display-sized texture was prepared (window changed since the
            // prescale, or the image needs no scaling yet). Stay on the loading
            // state until the background resize lands: painting the
            // full-resolution frame meanwhile would upload it to the sprite
            // atlas, which is what caused RSS to climb on integrated GPUs.
            self.resample.awaiting_first = true;
        }
        self.viewport.reset_view();
        self.chrome.pending_window_resize = self.should_resize_window(cx);
        self.chrome.first_image_loaded = true;
        self.session.finish_load();
        self.trim_cache();

        if origin.file_path().is_none() {
            // Memory images have no folder to navigate and any scan for the
            // previous file must not select them later.
            self.session.folder = None;
            self.session.folder_scan.key = None;
            self.session.folder_scan.discard();
        }
        let watch_dir = self
            .session
            .folder
            .as_ref()
            .map(|folder| folder.dir.clone())
            .or_else(|| {
                origin
                    .file_path()
                    .and_then(std::path::Path::parent)
                    .map(std::path::Path::to_path_buf)
            });
        self.auto_reload.set_dir(watch_dir);
        self.service.log_cache_stats("image installed");

        // Recording every slideshow step would rewrite settings.json once per
        // step and rotate the recent list through the whole folder. The
        // current image is recorded once when playback stops.
        if !self.playback.active {
            self.record_current_recent(cx);
        }

        self.publish_menu_state(cx);
        self.schedule_preload(cx);
        self.refresh_file_info(cx);
        if !self.session.pending_transforms.is_empty() {
            self.start_transform_task(cx);
        }
        self.drain_pending_auto_reload(cx);
        cx.notify();
    }

    /// Point the window at the file that just failed to load, so the error
    /// screen and the menus refer to it instead of the previous image.
    fn adopt_pending_path(&mut self) {
        let Some(path) = self.session.pending_path.take() else {
            return;
        };
        self.session.title_text = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(crate::theme::APP_DISPLAY_NAME)
            .to_string()
            .into();
        self.session.origin = Some(DocumentOrigin::File(path));
    }

    fn install_error(&mut self, error: ImageError, cx: &mut Context<Self>) {
        // A superseded or aborted load must not replace the image on screen
        // with an error screen; that path is only used when the job vanished.
        if error.kind() == ImageErrorKind::Cancelled {
            self.session.finish_load();
            self.session.pending_path = None;
            self.publish_menu_state(cx);
            cx.notify();
            return;
        }
        let failed_path = self
            .session
            .pending_path
            .as_deref()
            .map(|path| path.display().to_string())
            .or_else(|| self.session.display_name().map(str::to_string))
            .unwrap_or_default();
        crate::log_warn!("could not load {failed_path} ({:?}): {error}", error.kind());
        self.adopt_pending_path();
        self.session.finish_load();
        // A failed file still needs watching: once the writer finishes or the
        // user replaces it, the same auto-reload path should retry the load.
        if let Some(path) = self.session.file_path_owned() {
            self.auto_reload.set_file_path_from_disk(&path);
            let watch_dir = self
                .session
                .folder
                .as_ref()
                .map(|folder| folder.dir.clone())
                .or_else(|| path.parent().map(Path::to_path_buf));
            self.auto_reload.set_dir(watch_dir);
        }
        // Nothing will paint the new document, so drop a resize still in
        // flight for it instead of letting it land after the error screen.
        self.teardown_displayed_document(cx);
        self.playback.animation_buffering = false;
        self.session.image_error = Some(error);
        self.session.image_width = 0;
        self.session.image_height = 0;
        self.session.image_size_bytes = 0;
        self.chrome.first_image_loaded = true;
        self.publish_menu_state(cx);
        self.refresh_file_info(cx);
        cx.notify();
        // A reload event that arrived while this load was running was queued
        // instead of dropped; replay it now that the load is no longer in
        // flight, so a file finished mid-load is not left on the error screen.
        self.drain_pending_auto_reload(cx);
    }

    fn should_resize_window(&self, cx: &Context<Self>) -> bool {
        if self.chrome.resize_suppressed {
            return false;
        }
        match app_state::state(cx).settings().window_resize_mode {
            2 => true,
            1 => self.chrome.launched_with_image && !self.chrome.first_image_loaded,
            _ => false,
        }
    }
}

/// Orientation a freshly decoded document should end up at.
///
/// A same-file reload restores the orientation the viewer currently holds —
/// including transforms the user applied while the reload was decoding — while
/// another file inherits only the rotation counter and resets per-image mirror.
fn load_target_orientation(
    same_file_reload: bool,
    current: ImageOrientation,
    rotation: u16,
) -> ImageOrientation {
    if same_file_reload {
        current
    } else {
        ImageOrientation::from_rotation(rotation)
    }
}

/// Whether `orientation` is exactly the plain rotation the cache key names, so
/// the document can be stored under `(path, rotation, mode)`.
fn orientation_matches_rotation_key(orientation: ImageOrientation, rotation: u16) -> bool {
    orientation == ImageOrientation::from_rotation(rotation)
}

/// Whether a cached document's file is still the one that was decoded.
fn file_matches(
    path: &Path,
    expected_size: u64,
    expected_modified: Option<std::time::SystemTime>,
) -> bool {
    std::fs::metadata(path).ok().is_some_and(|metadata| {
        metadata.len() == expected_size && metadata.modified().ok() == expected_modified
    })
}

#[cfg(test)]
mod tests {
    use super::{file_matches, load_target_orientation, orientation_matches_rotation_key};
    use crate::image_document::{ImageOrientation, ImageTransform};

    #[test]
    fn orientation_cache_key_requires_the_plain_inherited_rotation() {
        let rotated = ImageOrientation::from_rotation(90);
        assert!(orientation_matches_rotation_key(rotated, 90));
        // Flip then Mirror is a plain R(180) while the rotation counter stays 0.
        let flipped_and_mirrored = ImageOrientation::default()
            .after(ImageTransform::Flip)
            .after(ImageTransform::Mirror);
        assert_eq!(flipped_and_mirrored, ImageOrientation::from_rotation(180));
        assert!(!orientation_matches_rotation_key(flipped_and_mirrored, 0));
    }

    #[test]
    fn same_file_reload_keeps_the_live_orientation_after_slow_decode_transforms() {
        let before = ImageOrientation::from_rotation(90);
        let rotated_while_loading = before.after(ImageTransform::Rotate90);
        assert_eq!(
            load_target_orientation(true, rotated_while_loading, 180),
            rotated_while_loading,
            "a transform applied during the reload must survive its completion"
        );
        assert_eq!(
            load_target_orientation(false, rotated_while_loading, 180),
            ImageOrientation::from_rotation(180),
            "another file inherits rotation only and resets the mirror"
        );
    }

    #[test]
    fn file_identity_requires_the_same_size_and_mtime() {
        let path = std::env::temp_dir().join(format!(
            "picviewer-cache-check-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&path, b"abc").unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();

        assert!(file_matches(&path, 3, Some(modified)));
        assert!(!file_matches(&path, 4, Some(modified)));
        assert!(!file_matches(&path, 3, None));

        let _ = std::fs::remove_file(path);
    }
}
