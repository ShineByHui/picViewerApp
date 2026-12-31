//! Pure workflow state machines shared by the app's controllers.
//!
//! These transitions do not touch GPUI, windows or background tasks: the app
//! owns spawning and textures, while the phase rules and stale-token checks
//! live here so race behaviour can be unit-tested without a UI harness.

use crate::image_document::ImageOrientation;

/// Where a file/memory load is in its decode → prescale → install pipeline.
///
/// `Decoding` and `Preparing` both count as "loading": the viewer keeps the
/// previous document on screen and waits for the replacement to be paintable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoadPhase {
    #[default]
    Idle,
    /// A decode job is in flight; the previous document stays visible.
    Decoding,
    /// Pixels are ready and the display-sized texture is being built before
    /// the document is installed.
    Preparing,
}

impl LoadPhase {
    pub fn is_loading(self) -> bool {
        !matches!(self, Self::Idle)
    }
}

/// Foreground load bookkeeping: a monotonic token plus the phase that owns it.
///
/// Async decodes and prescales compare their captured token against
/// [`LoadState::is_current`] before installing anything; cancelling bumps the
/// token so a late result can never be applied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoadState {
    phase: LoadPhase,
    token: u64,
}

impl LoadState {
    pub fn phase(self) -> LoadPhase {
        self.phase
    }

    pub fn token(self) -> u64 {
        self.token
    }

    pub fn is_loading(self) -> bool {
        self.phase.is_loading()
    }

    /// Start a foreground load and return its token.
    pub fn begin(&mut self) -> u64 {
        self.token = self.token.wrapping_add(1);
        self.phase = LoadPhase::Decoding;
        self.token
    }

    /// Decode finished; the display-sized texture is being prepared.
    /// Loading stays true until [`Self::finish`].
    ///
    /// Only a load in [`LoadPhase::Decoding`] advances: a stray call while
    /// idle (or already preparing) leaves the state untouched, so it cannot
    /// make an idle viewer report `is_loading`.
    pub fn begin_install(&mut self) {
        if self.phase == LoadPhase::Decoding {
            self.phase = LoadPhase::Preparing;
        }
    }

    pub fn finish(&mut self) {
        self.phase = LoadPhase::Idle;
    }

    /// Whether `token` still owns the current load.
    pub fn is_current(self, token: u64) -> bool {
        self.token == token
    }

    /// Invalidate any callback still holding the current token without starting
    /// a replacement load (stops a slideshow step that was cancelled).
    pub fn invalidate(&mut self) {
        self.token = self.token.wrapping_add(1);
    }

    /// Drop the load and invalidate its callbacks in one step.
    pub fn cancel(&mut self) {
        self.phase = LoadPhase::Idle;
        self.token = self.token.wrapping_add(1);
    }
}

/// Proxy ↔ full-resolution migration for a document that started as a proxy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProxyMigration {
    #[default]
    Idle,
    /// Full-resolution decode/prescale is in flight for `token`/`orientation`.
    Upgrading {
        token: u64,
        orientation: ImageOrientation,
    },
    /// The proxy texture is being scaled before swapping back.
    Downgrading { token: u64 },
    /// Full-resolution reload failed; do not retry until another image opens.
    Failed,
}

impl ProxyMigration {
    pub fn is_upgrading(self) -> bool {
        matches!(self, Self::Upgrading { .. })
    }

    pub fn is_downgrading(self) -> bool {
        matches!(self, Self::Downgrading { .. })
    }

    pub fn begin_upgrade(&mut self, token: u64, orientation: ImageOrientation) {
        *self = Self::Upgrading { token, orientation };
    }

    /// Clear the upgrading state only when `token`/`orientation` still own it.
    pub fn finish_upgrade(&mut self, token: u64, orientation: ImageOrientation) -> bool {
        if *self == (Self::Upgrading { token, orientation }) {
            *self = Self::Idle;
            true
        } else {
            false
        }
    }

    pub fn upgrade_failed(&mut self) {
        *self = Self::Failed;
    }

    pub fn begin_downgrade(&mut self, token: u64) {
        *self = Self::Downgrading { token };
    }

    /// Clear the downgrading state only when `token` still owns it.
    pub fn finish_downgrade(&mut self, token: u64) -> bool {
        if *self == (Self::Downgrading { token }) {
            *self = Self::Idle;
            true
        } else {
            false
        }
    }

    pub fn reset(&mut self) {
        *self = Self::Idle;
    }
}

/// What the crop window is showing / doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CropPhase {
    #[default]
    Editing,
    /// The selection is being cropped on the background executor.
    Applying,
    /// The cropped result is shown for review.
    Review,
    /// The cropped result is being encoded for the overwrite confirmation.
    PreparingOverwrite,
}

impl CropPhase {
    pub fn is_review(self) -> bool {
        matches!(self, Self::Review | Self::PreparingOverwrite)
    }
}

/// Display-sized preview texture state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreviewLoad {
    #[default]
    Idle,
    /// The first preview waits for the render pass so it uses the real size.
    Waiting,
    Loading,
}

/// Full-resolution decode used when the proxy is too small for the preview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FullPreview {
    #[default]
    Idle,
    Loading,
    /// Do not retry on every render; reset clears it.
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_state_generates_tokens_and_keeps_loading_through_prescale() {
        let mut state = LoadState::default();
        assert_eq!(state.phase(), LoadPhase::Idle);
        assert!(!state.is_loading());

        let token = state.begin();
        assert_eq!(state.token(), token);
        assert_eq!(state.phase(), LoadPhase::Decoding);
        assert!(state.is_loading());
        assert!(state.is_current(token));

        state.begin_install();
        assert_eq!(state.phase(), LoadPhase::Preparing);
        assert!(state.is_loading());
        assert!(state.is_current(token), "prescale keeps the same token");

        state.finish();
        assert_eq!(state.phase(), LoadPhase::Idle);
        assert!(!state.is_loading());
        assert_eq!(state.token(), token);
    }

    #[test]
    fn begin_install_only_advances_a_decoding_load() {
        let mut state = LoadState::default();
        state.begin_install();
        assert_eq!(
            state.phase(),
            LoadPhase::Idle,
            "an idle viewer is not a load to install"
        );
        assert!(!state.is_loading());

        let token = state.begin();
        state.begin_install();
        state.begin_install();
        assert_eq!(
            state.phase(),
            LoadPhase::Preparing,
            "a repeated call is a no-op"
        );
        assert!(state.is_current(token));

        state.finish();
        state.begin_install();
        assert_eq!(state.phase(), LoadPhase::Idle, "a finished load stays idle");
        assert_eq!(state.token(), token);
    }

    #[test]
    fn a_newer_load_or_cancel_invalidates_older_tokens() {
        let mut state = LoadState::default();
        let first = state.begin();
        let second = state.begin();
        assert_ne!(first, second);
        assert!(!state.is_current(first));
        assert!(state.is_current(second));

        state.invalidate();
        assert!(!state.is_current(second));
        assert_eq!(state.token(), second.wrapping_add(1));

        let third = state.begin();
        state.cancel();
        assert_eq!(state.phase(), LoadPhase::Idle);
        assert!(!state.is_loading());
        assert!(!state.is_current(third), "a cancelled load never lands");
    }

    #[test]
    fn token_wraps_instead_of_stalling() {
        let mut state = LoadState {
            phase: LoadPhase::Idle,
            token: u64::MAX,
        };
        assert_eq!(state.begin(), 0);
        assert!(state.is_current(0));
    }

    #[test]
    fn stale_proxy_callbacks_do_not_clear_a_newer_migration() {
        let mut proxy = ProxyMigration::default();
        let orientation = ImageOrientation::from_rotation(90);
        assert_eq!(proxy, ProxyMigration::Idle);

        proxy.begin_upgrade(7, orientation);
        assert!(proxy.is_upgrading());
        assert!(!proxy.finish_upgrade(6, orientation), "wrong token");
        assert!(
            !proxy.finish_upgrade(7, ImageOrientation::default()),
            "wrong orientation"
        );
        assert!(proxy.is_upgrading());
        assert!(proxy.finish_upgrade(7, orientation));
        assert_eq!(proxy, ProxyMigration::Idle);

        proxy.begin_downgrade(8);
        assert!(proxy.is_downgrading());
        assert!(!proxy.finish_downgrade(7));
        assert!(proxy.is_downgrading());
        assert!(proxy.finish_downgrade(8));
        assert_eq!(proxy, ProxyMigration::Idle);
    }

    #[test]
    fn failed_upgrade_blocks_until_reset() {
        let mut proxy = ProxyMigration::default();
        proxy.upgrade_failed();
        assert_eq!(proxy, ProxyMigration::Failed);
        assert!(!proxy.is_upgrading());
        proxy.reset();
        assert_eq!(proxy, ProxyMigration::Idle);
    }

    #[test]
    fn crop_review_covers_overwrite_encoding() {
        assert!(!CropPhase::Editing.is_review());
        assert!(!CropPhase::Applying.is_review());
        assert!(CropPhase::Review.is_review());
        assert!(CropPhase::PreparingOverwrite.is_review());
    }
}
