//! Rotate/mirror/flip, executed off the UI thread.
//!
//! Pixel work is proportional to every resident frame, so a 40 MP photo or a
//! multi-frame animation used to block the render thread on each key press.
//! Requests are queued and drained by one background task; the previous image
//! stays on screen until the transformed document is ready.

use super::{LoadPhase, MainWindow};
use crate::errors::ImageError;
use crate::image_document::{ImageDocument, ImageOrientation, ImageTransform};
use crate::viewport::ViewState;
use gpui_kit::{Context, Priority};
use std::time::Instant;

impl MainWindow {
    pub(super) fn apply_transform(&mut self, transform: ImageTransform, cx: &mut Context<Self>) {
        if self.session.document.is_none() {
            return;
        }
        self.session.pending_transforms.push_back(transform);
        if self.session.load.phase() == LoadPhase::Preparing {
            // The incoming document is being prescaled; hold the request for
            // the new document instead of transforming the old one, which the
            // prescale completion would overwrite (or which would race it).
            return;
        }
        self.start_transform_task(cx);
    }

    pub(super) fn start_transform_task(&mut self, cx: &mut Context<Self>) {
        if self.session.transform_task.is_some() {
            return;
        }
        let Some(document) = self.session.document.clone() else {
            return;
        };
        let backup = self.session.proxy_backup.clone();
        let transforms: Vec<ImageTransform> = self.session.pending_transforms.drain(..).collect();
        if transforms.is_empty() {
            return;
        }
        let token = self.session.load.token();
        let generation = self.session.document_generation;
        let start_rotation = self.session.rotation;
        let start_orientation = self.session.orientation;
        let transforms_for_requeue = transforms.clone();
        let started = Instant::now();
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::High, async move {
                let mut document = document;
                let mut backup = backup;
                let mut rotation = start_rotation;
                let mut orientation = start_orientation;
                for transform in transforms {
                    document = document.transformed(transform)?;
                    rotation = rotation_after(rotation, transform);
                    orientation = orientation.after(transform);
                    if let Some(current) = backup.take() {
                        backup = current.transformed(transform).ok();
                    }
                }
                Ok::<_, ImageError>((document, backup, rotation, orientation))
            });
        self.session.transform_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.session.transform_task = None;
                if this.session.load.token() != token {
                    // Another navigation superseded this load; the transforms
                    // belonged to the old document.
                    this.session.pending_transforms.clear();
                    return;
                }
                let preempted = this.session.document_generation != generation
                    || this.session.load.phase() == LoadPhase::Preparing;
                if preempted {
                    // The document changed while the pixels were transformed
                    // (a new image installed or is being prescaled). Carry the
                    // requests over to the new document instead of dropping
                    // the keypress.
                    let newer = std::mem::take(&mut this.session.pending_transforms);
                    this.session.pending_transforms = transforms_for_requeue.into();
                    this.session.pending_transforms.extend(newer);
                    if this.session.load.phase() == LoadPhase::Idle
                        && this.session.document.is_some()
                    {
                        this.start_transform_task(cx);
                    }
                    return;
                }
                let more_pending = !this.session.pending_transforms.is_empty();
                match result {
                    Ok((document, backup, rotation, orientation)) => {
                        crate::log_debug!("transform batch took {:?}", started.elapsed());
                        this.install_transformed(document, backup, rotation, orientation, cx);
                        if more_pending {
                            this.start_transform_task(cx);
                        }
                    }
                    Err(error) => {
                        this.session.pending_transforms.clear();
                        crate::windows::open_alert(
                            cx,
                            crate::ui::error_text::image_message(&error),
                        );
                    }
                }
            });
        }));
    }

    fn install_transformed(
        &mut self,
        document: ImageDocument,
        backup: Option<ImageDocument>,
        rotation: u16,
        orientation: ImageOrientation,
        cx: &mut Context<Self>,
    ) {
        let rotation_changed = rotation != self.session.rotation;
        self.session.rotation = rotation;
        self.session.orientation = orientation;
        if rotation_changed {
            // Cached neighbours were decoded with the old orientation.
            self.service.clear_cache();
        }
        self.set_displayed_document(document.clone(), cx);
        self.service.set_current_document(&document, None);
        self.set_proxy_backup(backup, None, cx);
        self.session.image_width = document.meta.width;
        self.session.image_height = document.meta.height;
        self.reset_animation(cx);
        // Rotation/mirror rebuilds the pixels, so the old display-sized texture
        // is stale; dropping it here re-resamples through the normal path.
        self.reset_display_texture(cx);
        if rotation_changed {
            self.schedule_preload(cx);
        }
        self.viewport.view = ViewState::default();
        self.publish_menu_state(cx);
        self.refresh_file_info(cx);
        cx.notify();
    }
}

fn rotation_after(rotation: u16, transform: ImageTransform) -> u16 {
    match transform {
        ImageTransform::Rotate90 => (rotation + 90) % 360,
        ImageTransform::Rotate180 => (rotation + 180) % 360,
        ImageTransform::Rotate270 => (rotation + 270) % 360,
        ImageTransform::Mirror | ImageTransform::Flip => rotation,
    }
}
