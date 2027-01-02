//! Test- and snapshot-only `MainWindow` accessors.
//!
//! Integration tests and the headless snapshot example drive the window
//! through these instead of widening the production API or reaching into
//! controller internals. The module is not compiled into release builds.

use super::{MainWindow, viewer_size};
use crate::app_state;
use crate::folder::Folder;
use crate::image_document::ImageDocument;
use gpui_kit::{App, Context, Pixels, Point, Window, px};

impl MainWindow {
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

    /// Whether the background folder scan has finished. Used by UI tests that
    /// depend on folder navigation being available.
    #[doc(hidden)]
    pub fn folder_ready(&self) -> bool {
        !self.session.folder_scan.is_scanning() && self.session.folder.is_some()
    }

    /// Number of entries in the installed folder. Used by UI tests that check
    /// whether Reload re-walked the directory.
    #[doc(hidden)]
    pub fn folder_len_for_test(&self) -> Option<usize> {
        self.session.folder.as_ref().map(Folder::len)
    }

    /// Whether a decoded document is installed and no load is in flight.
    #[doc(hidden)]
    pub fn image_ready(&self) -> bool {
        self.session.document.is_some() && !self.session.is_loading()
    }

    /// Whether the ⌘F finder overlay is open.
    #[doc(hidden)]
    pub fn finder_open_for_test(&self) -> bool {
        self.find.is_open()
    }

    /// Open a top-level menu bar dropdown and return its translated labels.
    #[doc(hidden)]
    pub fn menu_bar_labels_for_test(
        &mut self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Vec<String> {
        self.toggle_menu_bar_menu(index, cx);
        self.chrome
            .menu_bar
            .as_ref()
            .map(|state| {
                state
                    .entries
                    .iter()
                    .map(|entry| entry.label.to_string())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Path of the gallery grid's highlighted tile, if the grid is open.
    #[doc(hidden)]
    pub fn gallery_selected_for_test(&self) -> Option<std::path::PathBuf> {
        self.gallery_selected_path()
    }

    /// Gallery grid scroll as `(offset_y, max_offset_y)`; offsets are
    /// non-positive, so `max_offset_y` is the distance to the bottom.
    #[doc(hidden)]
    pub fn gallery_scroll_for_test(&self) -> (f32, f32) {
        let base = self.gallery.strip.scroll.0.borrow().base_handle.clone();
        (base.offset().y.as_f32(), base.max_offset().y.as_f32())
    }

    /// Whether the shortcut reference overlay (`?`) is open.
    #[doc(hidden)]
    pub fn shortcut_sheet_open_for_test(&self) -> bool {
        self.shortcut_sheet.open
    }

    /// Shortcut sheet body scroll as `(offset_y, max_offset_y)`; offsets are
    /// non-positive, so `max_offset_y` is the distance to the bottom.
    #[doc(hidden)]
    pub fn shortcut_sheet_scroll_for_test(&self) -> (f32, f32) {
        let handle = &self.shortcut_sheet.scroll;
        (handle.offset().y.as_f32(), handle.max_offset().y.as_f32())
    }

    /// Whether culling (selection review) mode is active.
    #[doc(hidden)]
    pub fn culling_active_for_test(&self) -> bool {
        self.culling.active
    }

    /// Culling totals as `(keep, reject, pending)` over the current folder.
    #[doc(hidden)]
    pub fn culling_counts_for_test(&self) -> (usize, usize, usize) {
        let counts = self.culling_counts();
        (counts.keep, counts.reject, counts.pending)
    }

    /// Whether the culling summary overlay is showing.
    #[doc(hidden)]
    pub fn culling_summary_open_for_test(&self) -> bool {
        self.culling.summary_open
    }

    /// Row counts of the docked lists as `[pending, keep, reject]`.
    #[doc(hidden)]
    pub fn culling_list_counts_for_test(&self) -> [usize; 3] {
        self.culling_list_counts()
    }

    /// Copy the kept images into the `Kept` subfolder, as the save button and
    /// the summary action do.
    #[doc(hidden)]
    pub fn culling_save_kept_for_test(&mut self, cx: &mut Context<Self>) {
        self.start_culling_copy_with(false, cx);
    }

    /// Text of the currently visible toast, if any.
    #[doc(hidden)]
    pub fn toast_text_for_test(&self) -> Option<String> {
        self.toast_message().map(|message| message.to_string())
    }

    /// Number of rows the finder is currently offering.
    #[doc(hidden)]
    pub fn finder_match_count_for_test(&self) -> usize {
        self.find.matches().len()
    }

    /// Index of the row the finder has highlighted.
    #[doc(hidden)]
    pub fn finder_selected_for_test(&self) -> usize {
        self.find.selected()
    }

    /// Centre of the finder's `index`-th result row, in window coordinates.
    ///
    /// The panel is centred horizontally and rows stack at fixed heights, so
    /// the point follows from the layout constants without measuring the
    /// rendered tree. `None` while the overlay is closed.
    #[doc(hidden)]
    pub fn finder_row_center_for_test(
        &self,
        index: usize,
        window: &Window,
        cx: &App,
    ) -> Option<Point<Pixels>> {
        if !self.find.is_open() {
            return None;
        }
        let settings = app_state::state(cx).settings();
        let top = super::find::panel_top(window, settings.hide_titlebar, settings.menu_bar_enabled);
        let width = window.viewport_size().width.as_f32();
        let left = (width - super::find::PANEL_WIDTH) / 2.;
        let y = top
            + super::find::INPUT_HEIGHT
            + super::find::SEPARATOR_HEIGHT
            + index as f32 * super::find::ROW_HEIGHT
            + super::find::ROW_HEIGHT / 2.;
        Some(Point::new(px(left + 40.), px(y)))
    }

    /// Current zoom scale, for the cross-window sync tests.
    #[doc(hidden)]
    pub fn view_scale_for_test(&self) -> f32 {
        self.viewport.view.scale
    }

    /// Current pan offset in logical pixels, for the cross-window sync tests.
    #[doc(hidden)]
    pub fn view_pan_for_test(&self) -> (f32, f32) {
        (self.viewport.view.pan_x, self.viewport.view.pan_y)
    }

    /// Pan the image the way the wheel path does, for the cross-window sync
    /// tests. Unlike writing `pan_x` directly this is clamped on the spot, so a
    /// test can drive a window to its own limit the way a user would.
    #[doc(hidden)]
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
    pub fn display_texture_size(&self) -> Option<(u32, u32)> {
        self.resample
            .resampled
            .as_ref()
            .map(|(key, _)| (key.width, key.height))
    }

    /// Whether the first display-sized texture is still being built (the
    /// viewer is showing its loading state). Used by UI tests.
    #[doc(hidden)]
    pub fn awaiting_first_texture(&self) -> bool {
        self.resample.awaiting_first
    }

    /// How many display-sized textures were installed from a background
    /// prescale. Used by UI tests to tell the prescale path from the fallback.
    #[doc(hidden)]
    pub fn prescaled_install_count(&self) -> u64 {
        self.resample.prescaled_installs
    }

    /// Side effects the render path has triggered so far. Steady repaints must
    /// leave these unchanged; see the render guard UI test.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn render_side_effects_for_test(&self) -> super::RenderSideEffects {
        super::RenderSideEffects {
            resample_tasks: self.resample.tasks_spawned,
            resample_debounces: self.resample.debounces_scheduled,
            proxy_tasks: self.render_effects.proxy_tasks,
            navigator_tasks: self.render_effects.navigator_tasks,
            thumb_batches: self.render_effects.thumb_batches,
            texture_releases: self.render_effects.texture_releases,
        }
    }

    /// Test-only observers for the transform orchestration.
    #[doc(hidden)]
    pub fn rotation_for_test(&self) -> u16 {
        self.session.rotation
    }

    #[doc(hidden)]
    pub fn image_size_for_test(&self) -> (u32, u32) {
        (self.session.image_width, self.session.image_height)
    }

    /// Test-only zoom entry point so integration tests can drive the proxy
    /// upgrade/downgrade without synthesising scroll events.
    #[doc(hidden)]
    pub fn zoom_for_test(&mut self, target: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_to_scale(target, None, window, cx);
    }

    /// Test-only entry point for the crop window.
    #[doc(hidden)]
    pub fn crop_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_crop(window, cx);
    }

    /// Test-only entry point that focuses the quick-bar zoom percent editor.
    #[doc(hidden)]
    pub fn begin_zoom_edit_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let percent = self
            .viewport
            .view
            .zoom_percent(window.scale_factor())
            .round() as i32;
        self.zoom_edit.begin(format!("{percent}"), None);
        window.focus(self.zoom_edit.focus_handle(), cx);
        cx.notify();
    }

    #[doc(hidden)]
    pub fn zoom_editing_for_test(&self) -> bool {
        self.zoom_edit.is_editing()
    }

    /// Test-only: pretend a prescale is in flight so transforms can be checked
    /// while the incoming document has not committed yet.
    ///
    /// A real prescale always follows a decode, and `LoadState::begin_install`
    /// only advances a decoding load, so start one before entering `Preparing`.
    #[doc(hidden)]
    pub fn enter_preparing_for_test(&mut self) {
        self.session.begin_load();
        self.session.load.begin_install();
    }

    /// Test-only: mark the sidebar's cached mtimes as freshly validated. The
    /// steady-repaint guard calls this before each frame so a slow runner
    /// cannot cross the 2 s revalidation tick and observe a legitimate stat
    /// batch.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn mark_sidebar_validated_for_test(&mut self) {
        self.sidebar.mark_validated_for_test();
    }

    #[doc(hidden)]
    pub fn pending_transforms_for_test(&self) -> usize {
        self.session.pending_transforms.len()
    }

    /// Test-only: finish the fake prescale, matching commit_document's drain.
    #[doc(hidden)]
    pub fn finish_preparing_for_test(&mut self, cx: &mut Context<Self>) {
        self.session.finish_load();
        if !self.session.pending_transforms.is_empty() {
            self.start_transform_task(cx);
        }
    }

    /// Test-only: deliver a watcher action without the OS watcher thread.
    #[doc(hidden)]
    pub fn deliver_auto_reload_for_test(
        &mut self,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.handle_auto_reload_action(super::auto_reload::Action::ReloadFile(path), cx);
    }

    #[doc(hidden)]
    pub fn pending_auto_reload_for_test(&self) -> Option<std::path::PathBuf> {
        self.session.pending_auto_reload.clone()
    }

    #[doc(hidden)]
    pub fn drain_pending_auto_reload_for_test(&mut self, cx: &mut Context<Self>) {
        self.drain_pending_auto_reload(cx);
    }

    /// Top-left pixel of the displayed document as RGBA.
    #[doc(hidden)]
    pub fn first_pixel_for_test(&self) -> Option<[u8; 4]> {
        let frame = self.session.document.as_ref()?.first_render()?;
        let bgra = frame.bgra();
        (bgra.len() >= 4).then(|| [bgra[2], bgra[1], bgra[0], bgra[3]])
    }

    /// Displayed orientation relative to the raw file: clockwise rotation and
    /// whether the image is mirrored.
    #[doc(hidden)]
    pub fn orientation_for_test(&self) -> (u16, bool) {
        (
            self.session.orientation.rotation,
            self.session.orientation.mirrored,
        )
    }

    /// Start a same-file reload through the normal load bookkeeping, leaving
    /// the background decode to the caller. Returns the rotation the job was
    /// started with.
    #[doc(hidden)]
    pub fn begin_same_file_reload_for_test(&mut self, cx: &mut Context<Self>) -> Option<u16> {
        let path = self.session.file_path_owned()?;
        let rotation = self.session.rotation;
        self.prepare_open(path, false, cx);
        Some(rotation)
    }

    /// Start a foreground load of `path` through the normal bookkeeping
    /// without spawning the background decode.
    #[doc(hidden)]
    pub fn begin_open_for_test(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        self.prepare_open(path, false, cx);
    }

    /// Deliver the decoded document for the load currently in flight.
    #[doc(hidden)]
    pub fn finish_load_for_test(
        &mut self,
        document: ImageDocument,
        decoded_rotation: u16,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.session.pending_path.clone() else {
            return;
        };
        let token = self.session.load.token();
        self.finish_load(path, token, decoded_rotation, Ok(document), cx);
    }

    /// Fail the load currently in flight, as a decode error would.
    #[doc(hidden)]
    pub fn fail_pending_load_for_test(&mut self, cx: &mut Context<Self>) {
        self.fail_pending_load_with_kind_for_test(
            crate::errors::ImageErrorKind::Decode,
            "simulated decode failure",
            cx,
        );
    }

    /// Fail the load currently in flight with an explicit error kind, so tests
    /// can exercise the I/O (and network-guidance) error page.
    #[doc(hidden)]
    pub fn fail_pending_load_with_kind_for_test(
        &mut self,
        kind: crate::errors::ImageErrorKind,
        message: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.session.pending_path.clone() else {
            return;
        };
        let token = self.session.load.token();
        let rotation = self.session.rotation;
        let error = crate::errors::ImageError::new(kind, message);
        self.finish_load(path, token, rotation, Err(error), cx);
    }

    #[doc(hidden)]
    pub fn image_failed_for_test(&self) -> bool {
        self.session.image_error.is_some()
    }

    /// Test-only: run the Save Frame As encoder for `frame` straight to
    /// `path`, bypassing the platform save dialog.
    #[doc(hidden)]
    pub fn save_frame_for_test(
        &mut self,
        frame: usize,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.session.document.clone() else {
            return;
        };
        let orientation = self.session.orientation;
        super::export::save_frame_to(document, frame, path, orientation, cx);
    }

    /// Test-only: pretend the pending load started on a network volume. Used
    /// on platforms/tests without a readable share to exercise the error-page
    /// network guidance path.
    #[doc(hidden)]
    pub fn set_load_on_network_for_test(&mut self, on_network: bool) {
        self.session.load_on_network = on_network;
    }

    /// Test-only: deliver a background network-path probe result for `path`
    /// and `token`, the way the late probe in `start_load` does. A token that
    /// no longer owns the session, or a path the session no longer holds,
    /// must be ignored.
    #[doc(hidden)]
    pub fn deliver_network_probe_for_test(
        &mut self,
        token: u64,
        path: std::path::PathBuf,
        on_network: bool,
        cx: &mut Context<Self>,
    ) {
        self.apply_network_probe(token, &path, on_network, cx);
    }

    /// Test-only: the current foreground load token.
    #[doc(hidden)]
    pub fn load_token_for_test(&self) -> u64 {
        self.session.load.token()
    }

    /// The one-line error summary the error page shows for the current
    /// failure, including the network-guidance choice. Delegates to the
    /// render path's own accessor. Used by UI tests.
    #[doc(hidden)]
    pub fn error_summary_for_test(&self) -> Option<gpui_kit::SharedString> {
        self.error_summary()
    }

    /// Clear the displayed image and return to the guide page.
    #[doc(hidden)]
    pub fn clear_image_for_test(&mut self, cx: &mut Context<Self>) {
        self.clear_current_image(cx);
    }

    /// Request a folder scan or rescan through the normal coalescing entry.
    #[doc(hidden)]
    pub fn request_folder_scan_for_test(
        &mut self,
        path: &std::path::Path,
        rescan: bool,
        cx: &mut Context<Self>,
    ) {
        self.request_folder_scan(path, rescan, cx);
    }

    #[doc(hidden)]
    pub fn folder_scan_generation_for_test(&self) -> u64 {
        self.session.folder_scan.generation
    }

    #[doc(hidden)]
    pub fn pending_folder_rescan_for_test(&self) -> bool {
        self.session.folder_scan.pending_rescan.is_some()
    }

    #[doc(hidden)]
    pub fn resample_generation_for_test(&self) -> u64 {
        self.resample.generation
    }

    /// Run the still-resample decision synchronously at an explicit zoom.
    #[doc(hidden)]
    pub fn request_resample_for_test(
        &mut self,
        zoom: f32,
        scale_factor: f32,
        cx: &mut Context<Self>,
    ) {
        let Self {
            resample,
            session,
            playback,
            ..
        } = self;
        resample.request_resample(scale_factor, zoom, session.document.as_ref(), playback, cx);
    }

    /// Deliver a completed still resample for `generation`, exercising the
    /// same acceptance guard the background task callback uses.
    #[doc(hidden)]
    pub fn deliver_still_resample_for_test(
        &mut self,
        generation: u64,
        width: u32,
        height: u32,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = super::ResampleKey {
            frame: 0,
            width,
            height,
            smooth: false,
        };
        let image = std::sync::Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 255])),
        )]));
        self.finish_still_resample(generation, key, Some(image), cx)
    }
}
