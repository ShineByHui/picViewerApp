//! Proxy upgrade/downgrade when the zoom crosses the proxy's useful range.

use super::document_controller::Prescaled;

use super::{MainWindow, ProxyMigration, release_document_images};
use crate::document_cache::CachePin;
use crate::errors::ImageError;
use crate::frame_bridge::gpu;
use crate::image_document::ImageDocument;
use gpui_kit::{Context, Priority};
use std::path::Path;
use std::time::Instant;

impl MainWindow {
    /// Replace the proxy kept for zoom-out and keep global memory accounting
    /// in sync. The previous backup's atlas entries are released here.
    pub(super) fn set_proxy_backup(
        &mut self,
        backup: Option<ImageDocument>,
        pin: Option<CachePin>,
        cx: &mut Context<Self>,
    ) {
        if let Some(previous) = self.session.proxy_backup.take() {
            release_document_images(&previous, cx);
        }
        self.service.set_backup_document(backup.as_ref(), pin);
        self.session.proxy_backup = backup;
    }

    /// Reload a proxied document at full resolution when the current zoom
    /// needs more detail. The proxy stays on screen until the swap.
    pub(super) fn start_proxy_upgrade(&mut self, cx: &mut Context<Self>) {
        if self.session.is_loading() || self.session.proxy != ProxyMigration::Idle {
            return;
        }
        let Some(document) = &self.session.document else {
            return;
        };
        if !document.is_proxy() {
            return;
        }
        let Some(path) = document.origin.file_path().map(Path::to_path_buf) else {
            return;
        };
        let mode = document.color_mode;
        let orientation = self.session.orientation;
        let token = self.session.load.token();
        // Build the display-sized texture at the current zoom in the same
        // background task, so the proxy stays on screen until the sharp frame
        // is ready instead of flashing a loading state.
        let plan = self.frame_plan_for(
            document,
            self.viewport.view.scale,
            self.chrome.last_scale_factor,
            cx,
        );
        self.session.begin_proxy_upgrade(token, orientation);
        #[cfg(debug_assertions)]
        {
            self.render_effects.proxy_tasks += 1;
        }

        let started = Instant::now();
        let background_path = path.clone();
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::High, async move {
                let document =
                    orientation.apply(ImageDocument::load_full(&background_path, mode)?)?;
                let prescaled = plan.and_then(|plan| {
                    let frame = document.first_render()?;
                    let resample = if plan.target.2 {
                        crate::resample::Resample::Smooth
                    } else {
                        crate::resample::Resample::Nearest
                    };
                    let image = crate::resample::resize_frame_image(
                        &*frame,
                        plan.target.0,
                        plan.target.1,
                        resample,
                    )?;
                    crate::log_debug!("prescale upgrade to {}x{}", plan.target.0, plan.target.1);
                    Some(Prescaled {
                        key: plan.key,
                        target: plan.target,
                        zoom: plan.zoom,
                        image: gpu(&image),
                    })
                });
                Ok::<_, ImageError>((document, prescaled))
            });
        cx.spawn(async move |this, cx| {
            let loaded = task.await;
            this.update(cx, |this, cx| {
                if !this.session.finish_proxy_upgrade(token, orientation) {
                    return;
                }
                match loaded {
                    Ok((document, mut prescaled)) => {
                        if this.session.load.token() != token
                            || this.session.orientation != orientation
                            || this.session.document.as_ref().is_none_or(|current| {
                                !current.is_proxy()
                                    || current.origin.file_path() != Some(path.as_path())
                            })
                        {
                            // Superseded while decoding; the next frame retries
                            // with the current state.
                            return;
                        }
                        // The zoom may have changed while the full image was
                        // decoding; a texture built for another zoom would be
                        // visibly wrong, so fall back to the first-render path.
                        let current = (
                            this.viewport.view.scale.to_bits(),
                            this.chrome.last_scale_factor.to_bits(),
                        );
                        if prescaled.as_ref().is_some_and(|plan| plan.zoom != current) {
                            prescaled = None;
                        }
                        // Keep the proxy for an inexpensive zoom-out. The
                        // full-resolution document this replaces was never
                        // displayed, so it has no atlas entries yet.
                        let backup_pin = this.service.take_current_pin();
                        let backup = this.session.document.take();
                        this.set_proxy_backup(backup, backup_pin, cx);
                        this.set_displayed_document(document.clone(), cx);
                        this.service.set_current_document(&document, None);
                        this.reset_display_texture(cx);
                        if let Some(prescaled) = prescaled {
                            this.apply_prescaled(prescaled, cx);
                        }
                        this.resample.clear_animation_resamples(cx);
                        crate::log_debug!(
                            "full-resolution upgrade {} took {:?}",
                            path.display(),
                            started.elapsed()
                        );
                        cx.notify();
                    }
                    Err(error) => {
                        this.session.proxy_upgrade_failed();
                        crate::log_warn!(
                            "could not reload full resolution for {}: {error}",
                            path.display()
                        );
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Release the full-resolution pixels when the zoom falls back below the
    /// proxy density, restoring the saved proxy without another decode.
    ///
    /// The proxy's display-sized texture is built first so the full image stays
    /// on screen until the swap, instead of flashing the loading state.
    pub(super) fn maybe_downgrade_proxy(
        &mut self,
        scale: f32,
        pixel_ratio: f32,
        cx: &mut Context<Self>,
    ) {
        if self.session.proxy.is_downgrading() {
            return;
        }
        let (plan, frame) = {
            let Some(backup) = self.session.proxy_backup.as_ref() else {
                return;
            };
            let Some(document) = self.session.document.as_ref() else {
                return;
            };
            if document.is_proxy()
                || backup.origin.file_path() != document.origin.file_path()
                || scale * pixel_ratio >= backup.proxy_scale() * 0.8
            {
                return;
            }
            (
                self.frame_plan_for(backup, scale, self.chrome.last_scale_factor, cx),
                backup.first_render(),
            )
        };
        let Some(frame) = frame else {
            self.swap_to_proxy_backup(None, cx);
            return;
        };
        let token = self.session.load.token();
        self.session.begin_proxy_downgrade(token);
        #[cfg(debug_assertions)]
        {
            self.render_effects.proxy_tasks += 1;
        }
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::High, async move {
                let plan = plan?;
                let resample = if plan.target.2 {
                    crate::resample::Resample::Smooth
                } else {
                    crate::resample::Resample::Nearest
                };
                let image = crate::resample::resize_frame_image(
                    &*frame,
                    plan.target.0,
                    plan.target.1,
                    resample,
                )?;
                crate::log_debug!("prescale downgrade to {}x{}", plan.target.0, plan.target.1);
                Some(Prescaled {
                    key: plan.key,
                    target: plan.target,
                    zoom: plan.zoom,
                    image: gpu(&image),
                })
            });
        cx.spawn(async move |this, cx| {
            let prescaled = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.session.load.token() != token || !this.session.finish_proxy_downgrade(token)
                {
                    return;
                }
                // The user may have zoomed back in while the proxy scaled.
                let current = this.viewport.view.scale * this.chrome.last_scale_factor;
                let still_out = this
                    .session
                    .document
                    .as_ref()
                    .is_some_and(|document| !document.is_proxy())
                    && this
                        .session
                        .proxy_backup
                        .as_ref()
                        .is_some_and(|backup| current < backup.proxy_scale() * 0.8);
                if !still_out {
                    return;
                }
                this.swap_to_proxy_backup(prescaled, cx);
            });
        })
        .detach();
    }

    /// Replace the full-resolution document with its saved proxy and install
    /// the texture prepared for it when the zoom still matches.
    fn swap_to_proxy_backup(&mut self, prescaled: Option<Prescaled>, cx: &mut Context<Self>) {
        let Some(backup) = self.session.proxy_backup.take() else {
            return;
        };
        let pin = self.service.take_backup_pin();
        self.service.set_backup_document(None, None);
        // The full-resolution texture goes back to the GPU atlas.
        self.set_displayed_document(backup, cx);
        if let Some(current) = self.session.document.as_ref() {
            self.service.set_current_document(current, pin);
        }
        self.reset_display_texture(cx);
        if let Some(prescaled) = prescaled {
            let current = (
                self.viewport.view.scale.to_bits(),
                self.chrome.last_scale_factor.to_bits(),
            );
            if prescaled.zoom == current {
                self.apply_prescaled(prescaled, cx);
            }
        }
        self.resample.clear_animation_resamples(cx);
        crate::log_debug!("released full-resolution pixels; back to proxy");
        cx.notify();
    }
}
