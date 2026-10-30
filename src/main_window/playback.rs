use super::*;

/// Animation playback and slideshow state.
pub(super) struct SlideshowController {
    pub(super) active: bool,
    pub(super) task: Option<Task<()>>,
    pub(super) animation_frame: usize,
    pub(super) animation_paused: bool,
    pub(super) animation_speed: i32,
    /// True while a lazily decoded animation is waiting for the next frame.
    pub(super) animation_buffering: bool,
    pub(super) animation_task: Option<Task<()>>,
}

impl Default for SlideshowController {
    fn default() -> Self {
        Self {
            active: false,
            task: None,
            animation_frame: 0,
            animation_paused: false,
            animation_speed: 100,
            animation_buffering: false,
            animation_task: None,
        }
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
