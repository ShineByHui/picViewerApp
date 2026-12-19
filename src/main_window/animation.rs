use super::{BACKGROUND_POLL_MS, MainWindow};
use gpui_kit::Context;
use std::time::Duration;

impl MainWindow {
    pub(super) fn stop_animation(&mut self, cx: &mut Context<Self>) {
        self.playback.animation_task = None;
        self.resample.clear_animation_resamples(cx);
        self.playback.animation_frame = 0;
        self.playback.animation_paused = false;
        self.playback.animation_buffering = false;
        // `animation_speed` is intentionally kept: like qView's QMovie, the
        // speed carries over to the next animation.
    }

    /// Reset animation playback state only.
    ///
    /// The display-sized texture is owned by `reset_display_texture`; clearing
    /// it here would silently drop a freshly installed prescale right after the
    /// commit (that was the 7.1.132 full-res-upload memory regression).
    pub(super) fn reset_animation(&mut self, cx: &mut Context<Self>) {
        self.resample.generation = self.resample.generation.wrapping_add(1);
        self.stop_animation(cx);
        self.refresh_animation_task(cx);
    }

    /// Cancel the running frame timer and restart it when playback is possible.
    /// A paused animation drops its task entirely instead of polling, so it
    /// costs nothing until it is resumed.
    pub(super) fn refresh_animation_task(&mut self, cx: &mut Context<Self>) {
        self.playback.animation_task = None;
        let playing = self
            .session
            .document
            .as_ref()
            .map(|document| document.is_animated())
            .unwrap_or(false)
            && !self.playback.animation_paused
            && self.playback.animation_speed > 0;
        if playing {
            self.start_animation_task(cx);
        }
    }

    pub(super) fn start_animation_task(&mut self, cx: &mut Context<Self>) {
        if self.playback.animation_task.is_some() {
            return;
        }
        self.playback.animation_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let delay = this
                    .update(cx, |this, _cx| {
                        let document = this.session.document.as_ref()?;
                        if !document.is_animated() {
                            return None;
                        }
                        if this.playback.animation_paused || this.playback.animation_speed <= 0 {
                            return None;
                        }
                        if !this.playback.window_visible {
                            // Keep the task alive but stop decoding frames and
                            // prefetching while the window is not presented.
                            return Some(Duration::from_millis(BACKGROUND_POLL_MS));
                        }
                        let base = document
                            .delays
                            .get(this.playback.animation_frame)
                            .copied()
                            .unwrap_or(100) as f64;
                        Some(Duration::from_millis(
                            ((base * 100.0 / this.playback.animation_speed.max(1) as f64) as u64)
                                .max(10),
                        ))
                    })
                    .ok()
                    .flatten();
                let Some(delay) = delay else {
                    break;
                };
                cx.background_executor().timer(delay).await;

                let visible = this
                    .update(cx, |this, _cx| this.playback.window_visible)
                    .unwrap_or(true);
                if !visible {
                    continue;
                }

                // Lazy animations can decode slower than playback. Wait briefly
                // for the next frame instead of skipping it outright; give up
                // after 500 ms so a stuck decoder cannot stall the slideshow.
                let mut waited_ms = 0u32;
                loop {
                    let ready = this
                        .update(cx, |this, _cx| {
                            let Some(document) = &this.session.document else {
                                return true;
                            };
                            if !document.is_animated() || this.playback.animation_paused {
                                return true;
                            }
                            let count = document.meta.frames.max(1) as usize;
                            let next = (this.playback.animation_frame + 1) % count;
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
                        let Some(count) = this
                            .session
                            .document
                            .as_ref()
                            .filter(|document| document.is_animated())
                            .map(|document| document.meta.frames.max(1) as usize)
                        else {
                            return false;
                        };
                        if !this.playback.animation_paused {
                            this.playback.animation_frame =
                                (this.playback.animation_frame + 1) % count;
                            // Ask the lazy decoder to run ahead of playback.
                            if let Some(document) = this.session.document.as_ref() {
                                document.prefetch_frame(this.playback.animation_frame);
                            }
                            this.resample.prefetch_animation_resamples(
                                this.session.document.as_ref(),
                                &mut this.playback,
                                cx,
                            );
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

    fn animation_available(&self) -> bool {
        !self.commands.blocked()
            && self
                .session
                .document
                .as_ref()
                .is_some_and(|document| document.is_animated())
    }

    pub(super) fn toggle_animation_pause(&mut self, cx: &mut Context<Self>) {
        if !self.animation_available() {
            self.show_unavailable_toast(cx);
            return;
        }
        self.playback.animation_paused = !self.playback.animation_paused;
        self.refresh_animation_task(cx);
        self.publish_menu_state(cx);
        cx.notify();
    }

    pub(super) fn next_animation_frame(&mut self, cx: &mut Context<Self>) {
        if !self.animation_available() {
            self.show_unavailable_toast(cx);
            return;
        }
        let count = match self.session.document.as_ref() {
            Some(document) if document.is_animated() => document.meta.frames.max(1) as usize,
            _ => return,
        };
        self.playback.animation_paused = true;
        self.playback.animation_frame = (self.playback.animation_frame + 1) % count;
        self.resample.prefetch_animation_resamples(
            self.session.document.as_ref(),
            &mut self.playback,
            cx,
        );
        self.refresh_animation_task(cx);
        self.publish_menu_state(cx);
        cx.notify();
    }

    pub(super) fn set_animation_speed(&mut self, speed: i32, cx: &mut Context<Self>) {
        if !self.animation_available() {
            self.show_unavailable_toast(cx);
            return;
        }
        // qView allows 0 (frame timer stopped) up to 1000%.
        self.playback.animation_speed = speed.clamp(0, 1000);
        self.refresh_animation_task(cx);
        cx.notify();
    }
}
