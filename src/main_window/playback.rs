use super::{
    BACKGROUND_POLL_MS, MIN_SLIDE_DISPLAY_MS, MainWindow, SLIDESHOW_LOAD_POLL_MS,
    SLIDESHOW_LOAD_WAIT_MS,
};
use crate::app_state;
use gpui_kit::{Context, Task};
use std::time::{Duration, Instant};

/// Animation playback and slideshow state.
pub(super) struct SlideshowController {
    pub(super) active: bool,
    pub(super) task: Option<Task<()>>,
    /// Load token of the last slideshow step, so stopping can cancel a step
    /// load that is still decoding instead of letting it land after the stop.
    pub(super) step_token: Option<u64>,
    pub(super) animation_frame: usize,
    pub(super) animation_paused: bool,
    pub(super) animation_speed: i32,
    /// True while a lazily decoded animation is waiting for the next frame.
    pub(super) animation_buffering: bool,
    pub(super) animation_task: Option<Task<()>>,
    /// Whether the platform is presenting this window. Hidden, minimized and
    /// fully covered windows keep their tasks alive but stop advancing, so a
    /// background viewer does not keep decoding and resampling.
    pub(super) window_visible: bool,
}

impl Default for SlideshowController {
    fn default() -> Self {
        Self {
            active: false,
            task: None,
            step_token: None,
            animation_frame: 0,
            animation_paused: false,
            animation_speed: 100,
            animation_buffering: false,
            animation_task: None,
            window_visible: true,
        }
    }
}

impl MainWindow {
    pub(super) fn toggle_slideshow(&mut self, cx: &mut Context<Self>) {
        if self.commands.blocked() {
            self.show_unavailable_toast(cx);
            return;
        }
        if self.playback.active {
            self.stop_slideshow(cx);
            return;
        }
        if self.session.file_path().is_none() {
            self.show_unavailable_toast(cx);
            return;
        }
        self.playback.active = true;
        self.publish_menu_state(cx);
        // publish_menu_state only refreshes menus; without a repaint the bar
        // button and the running badge keep their old state until the first
        // step lands a whole interval later.
        cx.notify();
        self.playback.task = Some(cx.spawn(async move |this, cx| {
            // The interval is measured from the previous step, not from the end
            // of the decode: qView's QTimer keeps ticking while the next file
            // loads, so waiting first and only then sleeping made every slide
            // cost `interval + decode` instead of `interval`.
            let mut cycle_start = Instant::now();
            loop {
                // Hidden windows keep the task alive but advance nothing:
                // no file loads, prefetch or resampling until the window is
                // presented again.
                let visible = this
                    .update(cx, |this, _cx| this.playback.window_visible)
                    .unwrap_or(true);
                if !visible {
                    cx.background_executor()
                        .timer(Duration::from_millis(BACKGROUND_POLL_MS))
                        .await;
                    continue;
                }
                // Wait for the image to be on screen — this is what stops a slow
                // decode from being skipped — but the time spent here counts
                // against the interval below rather than extending it.
                let mut waited_ms = 0u32;
                loop {
                    let Some((active, loading)) = this
                        .update(cx, |this, _cx| {
                            (this.playback.active, this.session.is_loading())
                        })
                        .ok()
                    else {
                        return;
                    };
                    if !active || !loading || waited_ms >= SLIDESHOW_LOAD_WAIT_MS {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(SLIDESHOW_LOAD_POLL_MS as u64))
                        .await;
                    waited_ms += SLIDESHOW_LOAD_POLL_MS;
                }
                let still_active = this
                    .update(cx, |this, _cx| this.playback.active)
                    .unwrap_or(false);
                if !still_active {
                    return;
                }

                let interval = this
                    .update(cx, |_this, cx| {
                        let seconds = app_state::state(cx).settings().slideshow_timer.max(0.1);
                        Duration::from_secs_f64(seconds)
                    })
                    .ok();
                let Some(interval) = interval else {
                    break;
                };

                // Lazy animations decode per frame. Keep the next frame warm,
                // but never let it push the tick back.
                let _ = this.update(cx, |this, _cx| {
                    if let Some(document) = &this.session.document
                        && document.is_animated()
                        && !this.playback.animation_paused
                    {
                        let count = document.meta.frames.max(1) as usize;
                        document.prefetch_frame((this.playback.animation_frame + 1) % count);
                    }
                });

                match (cycle_start + interval).checked_duration_since(Instant::now()) {
                    Some(remaining) => cx.background_executor().timer(remaining).await,
                    // Decoding outlasted the interval: advance now, but give the
                    // frame a moment on screen instead of flashing past it.
                    None => {
                        cx.background_executor()
                            .timer(Duration::from_millis(MIN_SLIDE_DISPLAY_MS))
                            .await
                    }
                }

                let keep = this
                    .update(cx, |this, cx| {
                        if !this.playback.active {
                            return false;
                        }
                        let reversed = app_state::state(cx).settings().slideshow_reversed;
                        let advanced = this.step_file(if reversed { -1 } else { 1 }, cx);
                        if advanced {
                            this.playback.step_token = Some(this.session.load_token);
                        } else {
                            // End of the folder without looping: stop instead of
                            // idling, like qView's cancelSlideshow(). Record the
                            // final image once instead of every step.
                            this.playback.active = false;
                            this.record_current_recent(cx);
                            this.release_slideshow_memory();
                            this.publish_menu_state(cx);
                            cx.notify();
                        }
                        advanced
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
                cycle_start = Instant::now();
            }
        }));
    }

    pub fn stop_slideshow_on_close(&mut self, cx: &mut Context<Self>) {
        if self.playback.active {
            self.stop_slideshow(cx);
        }
    }

    pub(super) fn stop_slideshow(&mut self, cx: &mut Context<Self>) {
        if !self.playback.active {
            return;
        }
        self.playback.active = false;
        self.playback.task = None;
        // Slideshow steps are not recorded one by one (that rewrote settings
        // every second); record where the user actually stopped.
        self.record_current_recent(cx);
        // A step load still decoding would install its image after the stop
        // and hold the viewer in the new document's loading state — the stop
        // then feels delayed by a whole decode. Drop it (and any proxy upgrade
        // it triggered) instead of waiting it out.
        if self.session.is_loading() && self.playback.step_token == Some(self.session.load_token) {
            self.session.load_task = None;
            self.session.prescale_task = None;
            self.session.finish_load();
            self.session.pending_path = None;
            self.session.reset_proxy();
            self.session.load_token = self.session.load_token.wrapping_add(1);
            // The cancelled step may hold a cache lease taken before its file
            // check; release it so the cleared cache can actually drop the entry.
            self.service.discard_pending_pin();
        }
        self.release_slideshow_memory();
        self.publish_menu_state(cx);
        cx.notify();
    }

    /// Drop slideshow-only memory once playback is over, whether the user
    /// stopped it or it reached the end of the folder. Cached neighbours are
    /// dropped, preload decodes already in flight are ignored, and the next
    /// navigation resumes normal preloading.
    fn release_slideshow_memory(&mut self) {
        self.playback.step_token = None;
        self.service.preload_suppressed = true;
        self.service.discard_pending_pin();
        self.service.clear_cache();
        self.service.log_cache_stats("slideshow stopped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_defaults_to_100_percent() {
        let playback = SlideshowController::default();
        assert_eq!(playback.animation_speed, 100);
        assert!(!playback.animation_paused);
        assert!(!playback.active);
    }
}
