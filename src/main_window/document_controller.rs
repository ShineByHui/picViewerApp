use super::*;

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
        let token = self.session.load_token;
        let mode = color_mode(cx);
        let rotation = self.session.rotation;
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
        // qView keeps the loaded pixmap on screen while the next file decodes
        // (`waitingOnLoad`); the title, dimensions and view state only change
        // once the new document is installed. Do the same here: only clear the
        // viewer when it has nothing to show in the first place.
        self.session.pending_path = Some(path.clone());
        // A cache lease from a superseded open must not attach to this load.
        self.service.discard_pending_pin();
        self.session.reset_proxy();
        // A prescale for the previous image must not land after this load.
        self.session.prescale_task = None;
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
            self.viewport.view = ViewState::default();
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
        let token = self.session.load_token;
        let rotation = self.session.rotation;
        let main = cx.entity().downgrade();
        crate::windows::open_crop_window(
            cx,
            main,
            document,
            token,
            rotation,
            window.scale_factor(),
        );
    }

    /// Show a file the crop window just wrote. Its pixels already include the
    /// inherited rotation, so the viewer's rotation is cleared to keep later
    /// loads from rotating the baked file a second time.
    pub(crate) fn open_baked_crop(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.session.rotation = 0;
        self.open_path(path, true, cx);
    }

    /// Apply a rotation/mirror/flip to the current document, keeping the
    /// proxy backup, cache accounting and inherited rotation in sync.
    pub(super) fn apply_transform(&mut self, transform: ImageTransform, cx: &mut Context<Self>) {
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
                self.set_displayed_document(transformed.clone(), cx);
                self.service.set_current_document(&transformed, None);
                if let Some(backup) = self.session.proxy_backup.take() {
                    // Rotating rebuilds every pixel, so the old backup's
                    // textures can go as soon as the new one is ready.
                    let images = gpu_all(backup.render_images());
                    let transformed_backup = backup.transformed(transform).ok();
                    release_images(images, cx);
                    self.set_proxy_backup(transformed_backup, None, cx);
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

    pub(super) fn open_path(&mut self, path: PathBuf, rescan_folder: bool, cx: &mut Context<Self>) {
        let path = self.prepare_open(path, rescan_folder, cx);
        let token = self.session.load_token;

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
            if self.playback.active && !crate::platform::current().is_network_path(&path) {
                if file_matches(&path, expected_size, expected_modified) {
                    self.finish_load(path, token, rotation, Ok(document), cx);
                } else {
                    self.service.discard_pending_entry();
                    self.start_load(path, token, rotation, cx);
                }
                return;
            }
            let background_path = path.clone();
            // The cache is keyed by path, so a file could have been replaced
            // since it was decoded. Check size and mtime off the UI thread
            // before using it.
            cx.spawn(async move |this, cx| {
                let unchanged = cx
                    .background_executor()
                    .spawn(async move {
                        file_matches(&background_path, expected_size, expected_modified)
                    })
                    .await;
                this.update(cx, |this, cx| {
                    if this.session.load_token != token {
                        return;
                    }
                    if unchanged {
                        this.finish_load(path, token, rotation, Ok(document), cx);
                    } else {
                        this.service.discard_pending_entry();
                        this.start_load(path, token, rotation, cx);
                    }
                })
                .ok();
            })
            .detach();
            return;
        }

        self.start_load(path, token, rotation, cx);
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
        self.session.pending_path = None;
        self.session.prescale_task = None;
        self.service.discard_pending_pin();
        self.session.reset_proxy();
        self.session.origin = Some(DocumentOrigin::Memory {
            name: name.clone(),
            source,
        });
        if self.session.document.is_none() {
            self.session.title_text = name.clone().into();
            self.session.image_width = 0;
            self.session.image_height = 0;
            self.session.image_size_bytes = 0;
            self.viewport.view = ViewState::default();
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
                if this.session.load_token != token {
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
    fn start_load(&mut self, path: PathBuf, token: u64, rotation: u16, cx: &mut Context<Self>) {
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
        self.session.load_task = Some(cx.spawn(async move |this, cx| {
            let result = receiver.await.unwrap_or_else(|_| {
                Err(ImageError::new(
                    ImageErrorKind::Cancelled,
                    "image load was cancelled",
                ))
            });
            this.update(cx, |this, cx| {
                if this.session.load_token == token {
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
        result: Result<ImageDocument, ImageError>,
        cx: &mut Context<Self>,
    ) {
        if token != self.session.load_token
            || self.session.pending_path.as_deref() != Some(path.as_path())
        {
            return;
        }
        // `loading` stays set until the document is committed: the prescale
        // step may run first, and the viewer must not fall through to the guide
        // page while the first image is being sized.
        match result {
            Ok(document) => {
                // The user may have rotated while the background load ran; the
                // document was decoded with `decoded_rotation`, so apply the
                // difference before installing it.
                let delta = (self.session.rotation + 360 - decoded_rotation % 360) % 360;
                // The cached pixels no longer match the displayed rotation;
                // commit will insert the rotated document as a fresh entry.
                if delta != 0 {
                    self.service.discard_pending_pin();
                }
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
        let token = self.session.load_token;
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
                if this.session.load_token != token {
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
        if let Some(previous) = self.session.document.replace(document) {
            release_document_images(&previous, cx);
        }
    }

    /// Remove the displayed document and release its atlas entries.
    pub(super) fn clear_displayed_document(&mut self, cx: &mut Context<Self>) {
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
        self.session.title_text = document.name.clone().into();
        self.session.image_width = document.meta.width;
        self.session.image_height = document.meta.height;
        self.session.image_size_bytes = document.meta.file_size;
        self.session.image_error = None;
        self.set_displayed_document(document.clone(), cx);
        let pin = self.service.take_pending_pin().or_else(|| {
            if self.playback.active {
                None
            } else {
                self.service
                    .insert_current_cache(&document, self.session.rotation)
            }
        });
        self.service.set_current_document(&document, pin);
        // The display-sized texture and its target belonged to the previous
        // document. The first render starts a background resize (the viewer
        // shows its loading state until the texture lands).
        self.reset_display_texture(cx);
        if let Some(prescaled) = prescaled {
            // Built while the previous document was still on screen, so the
            // swap below paints the new image directly instead of a loading
            // gap. The full-resolution frames were never painted.
            self.apply_prescaled(prescaled, cx);
        }
        self.reset_animation(cx);
        self.viewport.view = ViewState::default();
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
        self.service.log_cache_stats("image installed");

        if self.session.record_recents
            && let Some(path) = origin.file_path()
        {
            cx.global_mut::<AppState>()
                .prefs
                .add_recent(&path.display().to_string());
            if settings.save_recents && settings.system_recents {
                crate::platform::current().note_recent_document(path);
            }
            self.schedule_recents_save(cx);
        }

        self.publish_menu_state(cx);
        self.schedule_preload(cx);
        self.refresh_file_info(cx);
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
        self.clear_displayed_document(cx);
        self.set_proxy_backup(None, None, cx);
        self.service.clear_current_and_backup();
        // Nothing will paint the new document, so drop a resize still in
        // flight for it instead of letting it land after the error screen.
        self.reset_display_texture(cx);
        self.stop_animation(cx);
        self.playback.animation_buffering = false;
        self.session.image_error = Some(error);
        self.session.image_width = 0;
        self.session.image_height = 0;
        self.session.image_size_bytes = 0;
        self.viewport.drag = None;
        self.chrome.pending_window_resize = false;
        self.chrome.first_image_loaded = true;
        self.publish_menu_state(cx);
        self.refresh_file_info(cx);
        cx.notify();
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
    use super::file_matches;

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
