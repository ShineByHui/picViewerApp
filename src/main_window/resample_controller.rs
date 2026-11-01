use super::*;

/// Display-sized texture cache, still and animated, for one window.
#[derive(Default)]
pub(super) struct ResampleController {
    /// Texture resampled to the current display size (qView's `scaleExpensively`).
    pub(super) resampled: Option<(ResampleKey, Arc<RenderImage>)>,
    /// Target size requested for the current zoom, shared by stills and frames.
    pub(super) target: Option<(u32, u32, bool)>,
    /// Frames pre-resampled in the background for the current display size.
    pub(super) animation: HashMap<ResampleKey, Arc<RenderImage>>,
    pub(super) animation_order: VecDeque<ResampleKey>,
    pub(super) animation_pending: HashSet<(ResampleKey, u64)>,
    pub(super) animation_generation: u64,
    pub(super) task: Option<Task<()>>,
    pub(super) debounce: Option<Task<()>>,
    pub(super) generation: u64,
    pub(super) last_zoom: Option<(u32, u32)>,
}

impl ResampleController {
    pub(super) fn current_render(
        &mut self,
        document: Option<&ImageDocument>,
        playback: &mut SlideshowController,
        cx: &mut Context<MainWindow>,
    ) -> Option<Arc<RenderImage>> {
        let (frame, animated, frame_index) = {
            let document = document?;
            // Frames are stored individually, so picking the current one is an
            // `Arc` clone with no pixel copy.
            playback.animation_buffering = false;
            let count = document.meta.frames.max(1) as usize;
            let index = playback.animation_frame % count;
            let frame = if document.is_animated() {
                playback.animation_buffering =
                    document.is_lazily_decoded() && !document.frame_ready(index);
                document
                    .frame_image(index)
                    .or_else(|| document.first_render())?
            } else {
                document.first_render()?
            };
            (frame, document.is_animated(), index)
        };

        if !animated {
            if let Some((_, image)) = self.resampled.clone() {
                return Some(image);
            }
            return Some(frame);
        }

        let Some((width, height, smooth)) = self.target else {
            return Some(frame);
        };
        if !animation_target_within_budget(width, height) {
            return Some(frame);
        }
        let key = ResampleKey {
            frame: frame_index,
            width,
            height,
            smooth,
        };
        let cached = self.animation.get(&key).cloned();
        // Keep the next frames warm on the background executor; until the
        // current frame's resample lands, draw the full-resolution texture and
        // let the GPU scale it.
        self.prefetch_animation_resamples(document, playback, cx);
        cached.or(Some(frame))
    }

    /// Queue background resampling for the current frame and a short lookahead.
    pub(super) fn prefetch_animation_resamples(
        &mut self,
        document: Option<&ImageDocument>,
        playback: &mut SlideshowController,
        cx: &mut Context<MainWindow>,
    ) {
        let Some((width, height, smooth)) = self.target else {
            return;
        };
        if !animation_target_within_budget(width, height) {
            return;
        }
        let jobs = {
            let Some(document) = document else {
                return;
            };
            if !document.is_animated() {
                return;
            }
            let count = document.meta.frames.max(1) as usize;
            let current = playback.animation_frame % count;
            let mut jobs = Vec::new();
            let generation = self.animation_generation;
            // A paused animation only needs the visible frame; prefetching
            // lookahead frames would burn CPU and cache for nothing.
            let lookahead = if playback.animation_paused {
                0
            } else {
                ANIMATION_RESAMPLE_LOOKAHEAD
            };
            for offset in 0..=lookahead {
                let index = (current + offset) % count;
                let key = ResampleKey {
                    frame: index,
                    width,
                    height,
                    smooth,
                };
                if self.animation.contains_key(&key)
                    || self.animation_pending.contains(&(key, generation))
                {
                    continue;
                }
                let Some(image) = document.frame_image(index) else {
                    // Lazy animations decode on demand; try again next frame.
                    document.prefetch_frame(index);
                    continue;
                };
                jobs.push((key, image));
            }
            jobs
        };

        for (key, image) in jobs {
            let priority = if key.frame == playback.animation_frame {
                Priority::High
            } else {
                // Lookahead work must not compete with the visible frame or
                // foreground decoding.
                Priority::Low
            };
            self.spawn_animation_resample(key, image, priority, cx);
        }
    }

    pub(super) fn spawn_animation_resample(
        &mut self,
        key: ResampleKey,
        image: Arc<RenderImage>,
        priority: Priority,
        cx: &mut Context<MainWindow>,
    ) {
        let generation = self.animation_generation;
        if !self.animation_pending.insert((key, generation)) {
            return;
        }
        let resample = if key.smooth {
            crate::resample::Resample::Smooth
        } else {
            crate::resample::Resample::Nearest
        };
        let task = cx
            .background_executor()
            .spawn_with_priority(priority, async move {
                let started = Instant::now();
                let result = crate::resample::resize_render_image(
                    &image, key.width, key.height, resample, 1,
                );
                crate::log_debug!(
                    "resample frame {} to {}x{} took {:?}",
                    key.frame,
                    key.width,
                    key.height,
                    started.elapsed()
                );
                result
            });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.resample.animation_pending.remove(&(key, generation));
                if this.resample.animation_generation != generation {
                    return;
                }
                if let Some(image) = result {
                    let current = key.frame == this.playback.animation_frame;
                    this.resample.insert_animation_resample(key, image);
                    // Next-frame results are picked up by the next animation
                    // tick; only a resample of the visible frame needs a redraw.
                    if current {
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn insert_animation_resample(&mut self, key: ResampleKey, image: Arc<RenderImage>) {
        if self.animation.insert(key, image).is_some() {
            return;
        }
        self.animation_order.push_back(key);
        while self.animation_order.len() > ANIMATION_RESAMPLE_CACHE {
            if let Some(oldest) = self.animation_order.pop_front() {
                self.animation.remove(&oldest);
            }
        }
    }

    /// Drop every cached frame; call when the document or target size changes.
    pub(super) fn clear_animation_resamples(&mut self) {
        self.animation.clear();
        self.animation_order.clear();
        self.animation_pending.clear();
        self.animation_generation = self.animation_generation.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_cache_starts_empty() {
        let resample = ResampleController::default();
        assert!(resample.resampled.is_none());
        assert!(resample.target.is_none());
        assert!(resample.animation.is_empty());
        assert_eq!(resample.generation, 0);
    }
}
