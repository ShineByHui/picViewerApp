//! Application-wide state: preferences plus handles to the open windows.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

use gpui_kit::{AnyWindowHandle, App, Entity, Global};

use crate::{
    decode_jobs::DecodeJobs,
    dialogs::{
        about::AboutDialog, crop::CropWindow, export::ExportDialog, message::MessageDialog,
        open_with::OpenWithDialog, options::OptionsDialog, progress::ProgressDialog,
        prompt::PromptDialog, welcome::WelcomeDialog,
    },
    document_cache::{DocumentCache, SharedDocumentCache},
    main_window::MainWindow,
    preload::PreloadMetrics,
    thumbnail_cache::ThumbnailCache,
};

use crate::action_scope::{ActionClass, ActionScope, UiMode, action_scope};
use crate::settings::Preferences;

/// A reused dialog window and, when the opener needs to talk to it, its view.
pub struct DialogSlot<T> {
    pub window: Option<AnyWindowHandle>,
    pub view: Option<Entity<T>>,
    /// A window is being created by a task; a second request in the same tick
    /// must join it instead of opening another one.
    pub pending: bool,
}

impl<T> Default for DialogSlot<T> {
    fn default() -> Self {
        Self {
            window: None,
            view: None,
            pending: false,
        }
    }
}

#[derive(Default)]
pub struct ProgressDialogs {
    pub slot: DialogSlot<ProgressDialog>,
    /// Cancel flag of the transfer currently shown in the progress window.
    pub cancel: Option<Arc<AtomicBool>>,
    /// Bumped for every download so a superseded transfer cannot update or
    /// hide the reused progress window.
    pub generation: u64,
}

/// Menu/command enablement derived from the active main window. Keeping this
/// as one snapshot prevents the individual `has_*` flags from drifting apart.
#[derive(Clone, Debug, Default)]
pub struct CommandState {
    pub has_image: bool,
    /// Whether the image is backed by a real file (not clipboard/download).
    pub has_file: bool,
    pub has_folder: bool,
    pub has_animation: bool,
    pub animation_paused: bool,
    pub has_undo: bool,
    pub fullscreen: bool,
    pub active_slideshow: bool,
    pub always_on_top: bool,
    /// The main window is showing the gallery grid instead of the image.
    pub gallery_active: bool,
    /// The main window is comparing two images.
    pub compare_active: bool,
    /// The current folder has at least two images to compare.
    pub compare_available: bool,
    /// The cursor-following magnifier is active.
    pub loupe_active: bool,
    /// The color picker readout is active.
    pub picker_active: bool,
    /// The folder is being reviewed in culling mode.
    pub culling_active: bool,
    /// Culling can start for the current image/folder.
    pub culling_available: bool,
    /// The crop window is the active surface; viewer commands cannot run.
    pub crop_active: bool,
    /// The crop window has reached its preview stage (Save Image As works).
    pub crop_review: bool,
    /// A dialog window (export/message) owns the keyboard.
    pub dialog_active: bool,
    /// Target of path-level commands in the active window: the viewer's
    /// current file, or the gallery's highlighted tile while the grid is up.
    pub active_image_path: Option<std::path::PathBuf>,
}

impl CommandState {
    /// True while a modal surface (crop window or dialog) owns the keyboard, so
    /// viewer commands must not run.
    pub fn blocked(&self) -> bool {
        self.crop_active || self.dialog_active
    }

    /// UI surface in front of the viewer in the active main window.
    pub fn ui_mode(&self) -> UiMode {
        if self.culling_active {
            UiMode::Culling
        } else if self.gallery_active {
            UiMode::Gallery
        } else {
            UiMode::Viewer
        }
    }

    /// Whether commands of `class` may run right now: the modal state is clear
    /// and the current mode's action scope allows them. Menus use this so they
    /// grey out exactly what the window handlers would refuse (see
    /// `action_scope::action_scope`).
    pub fn action_allowed(&self, class: ActionClass) -> bool {
        !self.blocked() && action_scope(self.ui_mode(), class) != ActionScope::Blocked
    }

    /// Fields that decide the menu's labels and enablement, excluding the
    /// current image. Used to keep slideshow ticks from rebuilding the menu.
    pub fn stable_menu_eq(&self, other: &Self) -> bool {
        self.has_image == other.has_image
            && self.has_file == other.has_file
            && self.has_folder == other.has_folder
            && self.has_undo == other.has_undo
            && self.fullscreen == other.fullscreen
            && self.active_slideshow == other.active_slideshow
            && self.always_on_top == other.always_on_top
            && self.gallery_active == other.gallery_active
            && self.compare_active == other.compare_active
            && self.compare_available == other.compare_available
            && self.loupe_active == other.loupe_active
            && self.picker_active == other.picker_active
            && self.culling_active == other.culling_active
            && self.culling_available == other.culling_available
            && self.crop_active == other.crop_active
            && self.crop_review == other.crop_review
            && self.dialog_active == other.dialog_active
    }

    /// The Open With submenu is built from the file's extension, so moving
    /// between files with the same extension does not change the menu.
    fn same_extension(&self, other: &Self) -> bool {
        match (
            self.active_image_path
                .as_deref()
                .and_then(|path| path.extension()),
            other
                .active_image_path
                .as_deref()
                .and_then(|path| path.extension()),
        ) {
            (Some(left), Some(right)) => left.eq_ignore_ascii_case(right),
            (None, None) => true,
            _ => false,
        }
    }
}

impl PartialEq for CommandState {
    fn eq(&self, other: &Self) -> bool {
        self.stable_menu_eq(other)
            && self.has_animation == other.has_animation
            && self.animation_paused == other.animation_paused
            && self.same_extension(other)
    }
}

impl Eq for CommandState {}

#[derive(Default)]
pub struct Dialogs {
    pub options: DialogSlot<OptionsDialog>,
    pub export: DialogSlot<ExportDialog>,
    pub about: DialogSlot<AboutDialog>,
    pub welcome: DialogSlot<WelcomeDialog>,
    pub crop: DialogSlot<CropWindow>,
    pub prompt: DialogSlot<PromptDialog>,
    /// Confirmations and delete prompts. Kept separate from `alert` so an
    /// error shown while a confirmation is open cannot clear its pending
    /// action.
    pub message: DialogSlot<MessageDialog>,
    /// OK-only error dialogs.
    pub alert: DialogSlot<MessageDialog>,
    pub progress: ProgressDialogs,
    pub open_with: DialogSlot<OpenWithDialog>,
}

/// Process-wide services shared by every viewer window.
#[derive(Default)]
pub struct SharedServices {
    /// Decoded neighbours shared by every viewer window.
    pub(crate) documents: SharedDocumentCache,
    /// In-flight decodes and preload markers shared by every viewer window.
    pub(crate) decode_jobs: DecodeJobs,
    /// Sidebar / guide-page thumbnails shared by every viewer window.
    pub(crate) thumbnails: ThumbnailCache,
    /// Shared preload probe/decode measurements.
    pub(crate) preload: PreloadMetrics,
}

/// Main-window registry and the state derived from it.
#[derive(Default)]
pub struct WindowRegistry {
    pub quit_subscription: Option<gpui_kit::Subscription>,
    pub active_main: Option<Entity<MainWindow>>,
    pub main_windows: Vec<Entity<MainWindow>>,
    /// A main window is being created by a task; new requests wait behind it.
    pub main_opening: bool,
    /// Files queued for their own main window while `main_opening` is set.
    pub pending_main_files: std::collections::VecDeque<std::path::PathBuf>,
    /// Window titles for the Window menu, keyed by entity id.
    pub window_titles: std::collections::HashMap<gpui_kit::EntityId, String>,
    /// Window id -> MainWindow entity id. Resolving a handle through the window
    /// root is impossible while that window is leased (as during action
    /// dispatch), so keep the mapping here.
    pub window_entities: std::collections::HashMap<gpui_kit::WindowId, gpui_kit::EntityId>,
}

/// Interface/focus state derived from windows and dialogs.
#[derive(Default)]
pub struct UiState {
    /// Menu enablement mirrored from the active window.
    pub commands: CommandState,
    /// The crop window is the active surface (mirrored into `commands`).
    pub crop_active: bool,
    /// The crop window is showing the post-crop preview.
    pub crop_review: bool,
    /// Windows of dialogs that currently block viewer commands.
    pub blocking_dialogs: std::collections::HashSet<gpui_kit::WindowId>,
    /// Zoom and pan are mirrored across main windows (View → Sync View).
    /// Session-only: it is a comparison aid, not a preference.
    pub sync_view: bool,
    pub dialogs: Dialogs,
}

pub struct AppState {
    pub prefs: Preferences,
    pub services: SharedServices,
    pub windows: WindowRegistry,
    pub ui: UiState,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl Global for AppState {}

impl AppState {
    pub fn new() -> Self {
        Self {
            prefs: Preferences::load(),
            services: SharedServices {
                documents: Rc::new(RefCell::new(DocumentCache::default())),
                decode_jobs: DecodeJobs::default(),
                thumbnails: ThumbnailCache::default(),
                preload: PreloadMetrics::default(),
            },
            windows: WindowRegistry::default(),
            ui: UiState::default(),
        }
    }

    /// Finished decodes for `path`, used by multi-window regression tests.
    #[doc(hidden)]
    #[cfg(debug_assertions)]
    pub fn decode_completions_for_test(&self, path: &std::path::Path) -> u64 {
        self.services.decode_jobs.completed_count(path)
    }

    pub fn settings(&self) -> &crate::settings::Settings {
        &self.prefs.options
    }

    pub fn settings_mut(&mut self) -> &mut crate::settings::Settings {
        &mut self.prefs.options
    }

    pub fn save(&self) {
        self.prefs.save();
    }
}

pub fn init(cx: &mut App) {
    crate::frame_bridge::init();
    let state = AppState::new();
    crate::theme::set_force_dark_mode(state.prefs.options.force_dark_mode);
    cx.set_global(state);
    // Popup menus are drawn inside the window; their navigation keys must win
    // over the viewer's action bindings, which resolve before key-down events.
    // The finder runs even earlier: Up/Down are bound to file navigation, so
    // the finder would otherwise step photos instead of its match list.
    cx.intercept_keystrokes(|event, window, cx| {
        let Some(root) = window.root::<gpui_kit::base::Root>().flatten() else {
            return;
        };
        let Ok(view) = root
            .read(cx)
            .view()
            .clone()
            .downcast::<crate::main_window::MainWindow>()
        else {
            return;
        };
        let handled = view.update(cx, |main, cx| {
            main.handle_zoom_edit_key(&event.keystroke, window, cx)
                || main.handle_finder_key(&event.keystroke, window, cx)
                || main.handle_menu_key(&event.keystroke, window, cx)
                || main.handle_shortcut_sheet_key(&event.keystroke, cx)
                || main.handle_culling_key(&event.keystroke, cx)
                || main.handle_loupe_key(&event.keystroke, cx)
                || main.handle_picker_key(&event.keystroke, cx)
                || main.handle_gallery_key(&event.keystroke, cx)
                || main.handle_compare_key(&event.keystroke, window, cx)
        });
        if handled {
            cx.stop_propagation();
        }
    })
    .detach();
    // Windows/Linux destroy a hidden window; drop the crop-active menu state
    // when that window goes away.
    cx.on_window_closed(|cx, window_id| {
        let is_crop = cx
            .global::<AppState>()
            .ui
            .dialogs
            .crop
            .window
            .map(|handle| handle.window_id() == window_id)
            .unwrap_or(false);
        if is_crop {
            crate::windows::set_crop_active(cx, false);
        }
        // Windows/Linux destroy a hidden dialog; drop its menu blocker.
        crate::windows::mark_dialog_blocker(cx, window_id, false);
        // A destroyed main window no longer contributes thumbnails.
        crate::windows::prune_main_windows(cx);
    })
    .detach();
}

pub fn state(cx: &App) -> &AppState {
    cx.global::<AppState>()
}

pub fn state_mut(cx: &mut App) -> &mut AppState {
    cx.global_mut::<AppState>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_state_defaults_to_disabled() {
        let state = CommandState::default();
        assert!(!state.has_image);
        assert!(!state.has_file);
        assert!(!state.has_folder);
        assert!(!state.has_animation);
        assert!(!state.animation_paused);
        assert!(!state.has_undo);
        assert!(!state.fullscreen);
        assert!(!state.active_slideshow);
        assert!(!state.always_on_top);
        assert!(state.active_image_path.is_none());
    }

    #[test]
    fn menu_state_ignores_paths_with_the_same_extension() {
        let first = CommandState {
            has_image: true,
            active_image_path: Some(std::path::PathBuf::from("/photos/one.jpg")),
            ..CommandState::default()
        };
        let second = CommandState {
            active_image_path: Some(std::path::PathBuf::from("/photos/two.JPG")),
            ..first.clone()
        };
        assert_eq!(first, second);

        let different = CommandState {
            active_image_path: Some(std::path::PathBuf::from("/photos/three.png")),
            ..first.clone()
        };
        assert_ne!(first, different);
    }

    #[test]
    fn dialog_registry_starts_empty() {
        let dialogs = Dialogs::default();
        assert!(dialogs.options.window.is_none());
        assert!(dialogs.options.view.is_none());
        assert!(dialogs.message.window.is_none());
        assert!(dialogs.progress.slot.window.is_none());
        assert!(dialogs.progress.cancel.is_none());
        assert_eq!(dialogs.progress.generation, 0);
    }
}
