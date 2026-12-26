use super::{MainWindow, ResampleKey, SlideshowController, TextureSlot, release_images};
use crate::app_state;
use crate::frame_bridge::{GpuFrame, gpu, gpu_all};
use crate::image_document::ImageDocument;
use gpui_kit::{Context, Priority, RenderImage, Task};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use std::sync::atomic::{AtomicU64, Ordering};

use picviewer_core::frame::FrameImage;

/// Frames where a still painted its full-resolution texture (which uploads it
/// to the sprite atlas). Should stay ~0 during normal navigation; a rising
/// count means the full-res upload path is active again.
static FULL_RES_STILL_PAINTS: AtomicU64 = AtomicU64::new(0);

pub(super) fn full_res_still_paints() -> u64 {
    FULL_RES_STILL_PAINTS.load(Ordering::Relaxed)
}

/// Animations resample per frame on the render thread; keep that under a
/// budget so playback stays smooth.
const ANIMATION_RESAMPLE_BUDGET: u64 = 4_000_000;

/// Keep a few resampled frames around (current + lookahead) without pinning
/// hundreds of megabytes: at the 4MP budget each frame is ~16 MiB. The cache
/// grows with the adaptive lookahead, capped so it cannot pin more than ~96 MiB.
const ANIMATION_RESAMPLE_CACHE_MIN: usize = 4;
const ANIMATION_RESAMPLE_CACHE_MAX: usize = 6;
/// How many frames ahead of the playhead to pre-resample. This is the floor;
/// `animation_lookahead` grows it when a frame takes longer to resample than
/// the frame delay, so slow frames are ready before the timer fires.
const ANIMATION_RESAMPLE_LOOKAHEAD: usize = 2;
const ANIMATION_RESAMPLE_LOOKAHEAD_MAX: usize = 4;

fn animation_target_within_budget(width: u32, height: u32) -> bool {
    (width as u64).saturating_mul(height as u64) <= ANIMATION_RESAMPLE_BUDGET
}

/// Adaptive prefetch window for animation frames.
///
/// `delay_ms` is the frame's base delay and `speed` the playback percentage.
/// Without a measurement, or when resampling is faster than the frame delay,
/// the default window is enough; a slow resample looks multiply further ahead.
fn lookahead_for(resample_ms: Option<f64>, delay_ms: f64, speed: i32) -> usize {
    let Some(resample_ms) = resample_ms else {
        return ANIMATION_RESAMPLE_LOOKAHEAD;
    };
    let effective_delay = (delay_ms * 100.0 / speed.max(1) as f64).max(10.0);
    let ahead = (resample_ms / effective_delay).ceil() as usize + 1;
    ahead.clamp(
        ANIMATION_RESAMPLE_LOOKAHEAD,
        ANIMATION_RESAMPLE_LOOKAHEAD_MAX,
    )
}

/// Display-sized texture cache, still and animated, for one window.
#[derive(Default)]
pub(super) struct ResampleController {
    /// Texture resampled to the current display size (qView's `scaleExpensively`).
    pub(super) resampled: TextureSlot<ResampleKey>,
    /// Target size requested for the current zoom, shared by stills and frames.
    pub(super) target: Option<(u32, u32, bool)>,
    /// Frames pre-resampled in the background for the current display size.
    pub(super) animation: HashMap<ResampleKey, Arc<RenderImage>>,
    pub(super) animation_order: VecDeque<ResampleKey>,
    pub(super) animation_pending: HashSet<(ResampleKey, u64)>,
    pub(super) animation_generation: u64,
    /// EWMA of one background frame resample. Drives the lookahead; `None`
    /// until the first frame has been measured.
    pub(super) animation_resample_ms: Option<f64>,
    /// Slots allowed in `animation` at the current lookahead. `0` means "use
    /// the default", so `Default` needs no custom constructor.
    pub(super) animation_cache_limit: usize,
    pub(super) task: Option<Task<()>>,
    pub(super) debounce: Option<Task<()>>,
    pub(super) generation: u64,
    pub(super) last_zoom: Option<(u32, u32)>,
    /// Number of textures installed from a background prescale. Used by UI
    /// tests to tell that path from the first-render fallback.
    pub(super) prescaled_installs: u64,
    /// A new document's first display-sized texture is being built on the
    /// background executor. Until it lands there is nothing to paint but the
    /// full-resolution frame, which must stay off the GPU atlas.
    pub(super) awaiting_first: bool,
}

impl ResampleController {
    /// Replace the display-sized texture and release the atlas entry of the
    /// one it replaces.
    pub(super) fn set_resampled(
        &mut self,
        value: Option<(ResampleKey, Arc<RenderImage>)>,
        cx: &mut Context<MainWindow>,
    ) {
        self.resampled.replace(value, cx);
    }

    /// Invalidate a background resample that is still in flight.
    ///
    /// Early-return paths (`target_size` None, smooth magnify, cache key hit)
    /// no longer spawn a replacement task, so they must bump the generation or
    /// the old task would install its stale texture at the new zoom.
    fn cancel_pending_task(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.task = None;
    }

    /// Debounced entry point for zoom/viewport changes.
    pub(super) fn schedule_resample(&mut self, scale_factor: f32, cx: &mut Context<MainWindow>) {
        if self.debounce.is_some() {
            return;
        }
        self.debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.resample.debounce = None;
                this.resample.request_resample(
                    scale_factor,
                    this.viewport.view.scale,
                    this.session.document.as_ref(),
                    &mut this.playback,
                    cx,
                );
            });
        }));
    }

    /// Rebuild the display-sized texture when the viewport zoom changed.
    ///
    /// Mirrors qView's `scaleExpensively()`: debounce 50ms, skip near-original
    /// sizes, and fall back to the full-resolution texture past 3x zoom.
    pub(super) fn request_resample(
        &mut self,
        scale_factor: f32,
        zoom: f32,
        document: Option<&ImageDocument>,
        playback: &mut SlideshowController,
        cx: &mut Context<MainWindow>,
    ) {
        let Some((image_width, image_height, frame_count)) = document.map(|document| {
            (
                document.meta.width,
                document.meta.height,
                document.meta.frames.max(1),
            )
        }) else {
            self.cancel_pending_task();
            return;
        };
        // A new document installs with `target == None`. Loads usually prescale
        // it before the swap; this fallback builds the first texture in the
        // background while the viewer shows its loading state, so the render
        // thread never blocks on it. Zoom changes keep the old texture on
        // screen and resample in the background.
        let first = self.target.is_none();
        let settings = app_state::state(cx).settings().clone();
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
            self.cancel_pending_task();
            self.set_resampled(None, cx);
            self.clear_animation_resamples(cx);
            self.target = None;
            // Nothing to scale; paint the document frame directly instead of
            // keeping the viewer on its loading state.
            self.awaiting_first = false;
            return;
        };
        let smooth = crate::resample::Resample::from_filtering_enabled(settings.filtering_enabled)
            == crate::resample::Resample::Smooth;
        // Magnifying with the smooth kernel would only double-blur what the GPU
        // already interpolates, so leave those to the GPU. Nearest resampling
        // is still worth it: it is what makes pixel art crisp past 100%.
        if width > image_width && height > image_height && smooth {
            self.cancel_pending_task();
            self.set_resampled(None, cx);
            self.clear_animation_resamples(cx);
            self.target = None;
            self.awaiting_first = false;
            return;
        }
        self.target = Some((width, height, smooth));
        self.clear_animation_resamples(cx);
        if frame_count > 1 {
            // Animations pre-resample current + lookahead in the background.
            // There is no single prescaled still texture to wait for; the
            // current frame paints full-resolution until its resample lands.
            self.cancel_pending_task();
            self.awaiting_first = false;
            self.set_resampled(None, cx);
            self.prefetch_animation_resamples(document, playback, cx);
            return;
        }
        let key = ResampleKey {
            frame: 0,
            width,
            height,
            smooth,
        };
        if self.resampled.as_ref().map(|(cached, _)| *cached) == Some(key) {
            self.cancel_pending_task();
            return;
        }
        // Built from the document's own pixels, always.
        let Some(source) = document
            .and_then(|document| document.first_render())
            .map(|frame| gpu(&frame))
        else {
            self.cancel_pending_task();
            return;
        };
        let resample = if smooth {
            crate::resample::Resample::Smooth
        } else {
            crate::resample::Resample::Nearest
        };
        // First paint of a new document: build the display-sized texture on the
        // background executor instead of the render thread. The full-resolution
        // frame is still never painted, so it is never uploaded to the GPU (on
        // integrated GPUs that was ~150 MiB per image); the viewer shows its
        // loading state until the texture lands.
        if first {
            self.generation = self.generation.wrapping_add(1);
            let generation = self.generation;
            self.awaiting_first = true;
            let task = cx
                .background_executor()
                .spawn_with_priority(Priority::High, async move {
                    let started = Instant::now();
                    let source = GpuFrame::new(source);
                    let result =
                        crate::resample::resize_frame_image(&source, width, height, resample)
                            .map(|frame| gpu(&frame));
                    crate::log_debug!(
                        "resample still to {}x{} took {:?}",
                        width,
                        height,
                        started.elapsed()
                    );
                    result
                });
            self.task = Some(cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    if this.resample.generation != generation {
                        return;
                    }
                    this.resample.task = None;
                    this.resample.awaiting_first = false;
                    if let Some(image) = result {
                        this.resample.set_resampled(Some((key, image)), cx);
                        // The display-sized texture is what `img()` paints from
                        // now on; the document's full-resolution texture can leave
                        // the sprite atlas until a zoom falls back to it.
                        this.release_displayed_document_images(cx);
                    }
                    cx.notify();
                });
            }));
            return;
        }
        // Zoom: keep the old texture on screen and rebuild in the background.
        // If the new document's first texture is still being built there is no
        // old texture to keep, so stay on the loading state until one exists —
        // painting the full-resolution frame would upload it to the atlas.
        self.generation = self.generation.wrapping_add(1);
        if self.resampled.is_some() {
            self.awaiting_first = false;
        }
        let generation = self.generation;
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::High, async move {
                let started = Instant::now();
                let source = GpuFrame::new(source);
                let result = crate::resample::resize_frame_image(&source, width, height, resample)
                    .map(|frame| gpu(&frame));
                crate::log_debug!(
                    "resample still to {}x{} took {:?}",
                    width,
                    height,
                    started.elapsed()
                );
                result
            });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.resample.generation != generation {
                    return;
                }
                this.resample.task = None;
                this.resample.awaiting_first = false;
                if let Some(image) = result {
                    this.resample.set_resampled(Some((key, image)), cx);
                    // The display-sized texture is what `img()` paints from
                    // now on; the document's full-resolution texture can leave
                    // the sprite atlas until a zoom falls back to it.
                    this.release_displayed_document_images(cx);
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn current_render(
        &mut self,
        document: Option<&ImageDocument>,
        playback: &mut SlideshowController,
        cx: &mut Context<MainWindow>,
    ) -> Option<Arc<RenderImage>> {
        // Lazy animations evict decoded frames on their worker thread; hand
        // those textures back before they accumulate one atlas entry each.
        if let Some(document) = document {
            let evicted = document.take_evicted_images();
            if !evicted.is_empty() {
                release_images(gpu_all(evicted), cx);
            }
        }
        // The first texture of a new document is being scaled in the
        // background; painting the full-resolution frame meanwhile would upload
        // it to the sprite atlas, which is exactly what the resample avoids.
        if self.awaiting_first {
            return None;
        }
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
        let frame = gpu(&frame);

        if !animated {
            if let Some(image) = self.resampled.image() {
                return Some(image);
            }
            FULL_RES_STILL_PAINTS.fetch_add(1, Ordering::Relaxed);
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

    /// A display-sized frame already prepared for playback, when the current
    /// zoom target matches. The navigator uses it as a small source instead of
    /// resampling a full-resolution frame down to 100 px on every tick.
    pub(super) fn cached_animation_frame(&self, frame: usize) -> Option<Arc<dyn FrameImage>> {
        let (width, height, smooth) = self.target?;
        let key = ResampleKey {
            frame,
            width,
            height,
            smooth,
        };
        let image = self.animation.get(&key)?;
        // The texture keeps its CPU bytes, so it can feed `resample` directly
        // without a pixel copy.
        Some(Arc::new(GpuFrame::new(image.clone())))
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
        // A paused animation only needs the visible frame; prefetching
        // lookahead frames would burn CPU and cache for nothing.
        let lookahead = match document {
            Some(document) if !playback.animation_paused && document.is_animated() => {
                self.animation_lookahead(playback, document)
            }
            _ => 0,
        };
        // One slot for the visible frame and one for the frame being inserted,
        // so a measured slow resample never evicts the frame on screen.
        self.animation_cache_limit =
            (lookahead + 2).clamp(ANIMATION_RESAMPLE_CACHE_MIN, ANIMATION_RESAMPLE_CACHE_MAX);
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
                let Some(image) = document.frame_image_if_ready(index) else {
                    // Lazy animations decode on demand; try again next frame.
                    document.prefetch_frame(index);
                    continue;
                };
                jobs.push((key, gpu(&image)));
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

    /// Frames to resample ahead of the playhead.
    ///
    /// With a measured resample cost, the window covers as many frame delays
    /// as one resample takes (plus the next frame), clamped between the
    /// default and the maximum. A long-delay animation therefore keeps the
    /// old two-frame window, while a 60 fps animation whose frame takes 40 ms
    /// to resample looks three or four frames ahead.
    fn animation_lookahead(
        &self,
        playback: &SlideshowController,
        document: &ImageDocument,
    ) -> usize {
        let delay_ms = document
            .delays
            .get(playback.animation_frame)
            .copied()
            .unwrap_or(100) as f64;
        lookahead_for(
            self.animation_resample_ms,
            delay_ms,
            playback.animation_speed,
        )
    }

    /// Feed one frame-resample duration into the lookahead EWMA.
    pub(super) fn record_animation_resample(&mut self, elapsed: Duration) {
        let millis = elapsed.as_secs_f64() * 1000.0;
        self.animation_resample_ms = Some(match self.animation_resample_ms {
            Some(previous) => previous * 0.7 + millis * 0.3,
            None => millis,
        });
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
                let source = GpuFrame(image);
                let result =
                    crate::resample::resize_frame_image(&source, key.width, key.height, resample)
                        .map(|frame| gpu(&frame));
                let elapsed = started.elapsed();
                crate::log_debug!(
                    "resample frame {} to {}x{} took {:?}",
                    key.frame,
                    key.width,
                    key.height,
                    elapsed
                );
                (result, elapsed)
            });
        cx.spawn(async move |this, cx| {
            let (result, elapsed) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.resample.record_animation_resample(elapsed);
                this.resample.animation_pending.remove(&(key, generation));
                if this.resample.animation_generation != generation {
                    return;
                }
                if let Some(image) = result {
                    let current = key.frame == this.playback.animation_frame;
                    let evicted = this.resample.insert_animation_resample(key, image);
                    // Next-frame results are picked up by the next animation
                    // tick; only a resample of the visible frame needs a redraw.
                    if current {
                        cx.notify();
                    }
                    release_images(evicted, cx);
                }
            });
        })
        .detach();
    }

    /// Cache a resampled frame, returning the textures evicted to make room.
    pub(super) fn insert_animation_resample(
        &mut self,
        key: ResampleKey,
        image: Arc<RenderImage>,
    ) -> Vec<Arc<RenderImage>> {
        if self.animation.insert(key, image).is_some() {
            return Vec::new();
        }
        self.animation_order.push_back(key);
        let limit = self
            .animation_cache_limit
            .clamp(ANIMATION_RESAMPLE_CACHE_MIN, ANIMATION_RESAMPLE_CACHE_MAX);
        let mut evicted = Vec::new();
        while self.animation_order.len() > limit {
            let Some(oldest) = self.animation_order.pop_front() else {
                break;
            };
            if let Some(image) = self.animation.remove(&oldest) {
                evicted.push(image);
            }
        }
        evicted
    }

    /// Drop every cached frame; call when the document or target size changes.
    pub(super) fn clear_animation_resamples(&mut self, cx: &mut Context<MainWindow>) {
        let images: Vec<_> = self.animation.drain().map(|(_, image)| image).collect();
        self.animation_order.clear();
        self.animation_pending.clear();
        self.animation_generation = self.animation_generation.wrapping_add(1);
        // Resample cost depends on the document and display size, so a
        // measurement from the previous one says nothing about the next.
        self.animation_resample_ms = None;
        release_images(images, cx);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_kit::RenderImage;
    use image::{Frame, Rgba, RgbaImage};

    use super::*;

    #[test]
    fn resample_cache_starts_empty() {
        let resample = ResampleController::default();
        assert!(resample.resampled.as_ref().is_none());
        assert!(resample.target.is_none());
        assert!(resample.animation.is_empty());
        assert_eq!(resample.generation, 0);
        assert!(!resample.awaiting_first);
    }

    #[test]
    fn cancelling_a_pending_resample_invalidates_its_generation() {
        let mut resample = ResampleController {
            generation: 3,
            ..Default::default()
        };
        resample.cancel_pending_task();
        assert_eq!(resample.generation, 4);
        assert!(resample.task.is_none());
    }

    #[test]
    fn animation_lookahead_grows_with_resample_cost() {
        // No measurement yet, or a resample much faster than the frame delay.
        assert_eq!(lookahead_for(None, 100.0, 100), 2);
        assert_eq!(lookahead_for(Some(5.0), 100.0, 100), 2);
        // One and a half frame delays per resample: three frames ahead.
        assert_eq!(lookahead_for(Some(150.0), 100.0, 100), 3);
        // Slow resamples cap at the maximum instead of growing without bound.
        assert_eq!(lookahead_for(Some(2_000.0), 100.0, 100), 4);
    }

    #[test]
    fn animation_lookahead_follows_speed_and_short_delays() {
        // 200% playback halves the effective delay, so the same cost needs a
        // wider window.
        assert_eq!(lookahead_for(Some(120.0), 100.0, 200), 4);
        // Very short frames still use a 10 ms floor.
        assert_eq!(lookahead_for(Some(25.0), 10.0, 1_000), 4);
        // A long-delay animation needs no extra lookahead.
        assert_eq!(lookahead_for(Some(40.0), 500.0, 100), 2);
    }

    #[test]
    fn animation_cache_limit_defaults_and_trims() {
        fn key(frame: usize) -> ResampleKey {
            ResampleKey {
                frame,
                width: 2,
                height: 2,
                smooth: false,
            }
        }
        fn image() -> Arc<RenderImage> {
            Arc::new(RenderImage::new(vec![Frame::new(RgbaImage::from_pixel(
                2,
                2,
                Rgba([0, 0, 0, 0]),
            ))]))
        }

        let mut resample = ResampleController::default();
        for frame in 0..10 {
            resample.insert_animation_resample(key(frame), image());
        }
        assert_eq!(resample.animation.len(), ANIMATION_RESAMPLE_CACHE_MIN);

        resample.animation_cache_limit = ANIMATION_RESAMPLE_CACHE_MAX;
        for frame in 10..16 {
            resample.insert_animation_resample(key(frame), image());
        }
        assert_eq!(resample.animation.len(), ANIMATION_RESAMPLE_CACHE_MAX);
        assert!(resample.animation_order.len() <= ANIMATION_RESAMPLE_CACHE_MAX);
    }
}
