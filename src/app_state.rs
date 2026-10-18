//! Application-wide state: preferences plus handles to the open windows.

use std::sync::{Arc, atomic::AtomicBool};

use gpui_kit::{AnyWindowHandle, App, Entity, Global};

use crate::{
    dialogs::{
        about::AboutDialog, info::InfoDialog, message::MessageDialog, open_with::OpenWithDialog,
        options::OptionsDialog, progress::ProgressDialog, prompt::PromptDialog,
    },
    main_window::MainWindow,
};

use crate::settings::Preferences;

pub struct AppState {
    pub prefs: Preferences,
    /// Whether at least one window currently has an image. Used for menu
    /// enablement, mirroring qView's `disableActions` logic.
    pub has_image: bool,
    pub has_folder: bool,
    pub has_animation: bool,
    pub animation_paused: bool,
    pub has_undo: bool,
    pub fullscreen: bool,
    /// Whether the *active* window is running a slideshow (drives the menu label).
    pub active_slideshow: bool,
    pub quit_subscription: Option<gpui_kit::Subscription>,
    /// Latest version reported by the update feed, shown in About.
    pub latest_update_version: Option<String>,
    pub active_main: Option<Entity<MainWindow>>,
    pub main_windows: Vec<Entity<MainWindow>>,
    /// Image shown by the active window. The File menu's Open With submenu is
    /// rebuilt from this path, so it follows the current image.
    pub active_image_path: Option<std::path::PathBuf>,
    /// Window titles for the Window menu, keyed by entity id.
    pub window_titles: std::collections::HashMap<gpui_kit::EntityId, String>,
    pub options_window: Option<AnyWindowHandle>,
    pub options_view: Option<Entity<OptionsDialog>>,
    pub about_window: Option<AnyWindowHandle>,
    pub about_view: Option<Entity<AboutDialog>>,
    pub welcome_window: Option<AnyWindowHandle>,
    pub info_window: Option<AnyWindowHandle>,
    pub info_view: Option<Entity<InfoDialog>>,
    pub prompt_window: Option<AnyWindowHandle>,
    pub prompt_view: Option<Entity<PromptDialog>>,
    pub message_window: Option<AnyWindowHandle>,
    pub message_view: Option<Entity<MessageDialog>>,
    pub progress_window: Option<AnyWindowHandle>,
    pub progress_view: Option<Entity<ProgressDialog>>,
    /// Cancel flag of the transfer currently shown in the progress window.
    pub progress_cancel: Option<Arc<AtomicBool>>,
    /// Bumped for every download so a superseded transfer cannot update or hide
    /// the reused progress window.
    pub progress_generation: u64,
    pub open_with_window: Option<AnyWindowHandle>,
    pub open_with_view: Option<Entity<OpenWithDialog>>,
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
            has_image: false,
            has_folder: false,
            has_animation: false,
            animation_paused: false,
            has_undo: false,
            fullscreen: false,
            active_slideshow: false,
            quit_subscription: None,
            latest_update_version: None,
            active_main: None,
            main_windows: Vec::new(),
            active_image_path: None,
            window_titles: std::collections::HashMap::new(),
            options_window: None,
            options_view: None,
            about_window: None,
            about_view: None,
            welcome_window: None,
            info_window: None,
            info_view: None,
            prompt_window: None,
            prompt_view: None,
            message_window: None,
            message_view: None,
            progress_window: None,
            progress_view: None,
            progress_cancel: None,
            progress_generation: 0,
            open_with_window: None,
            open_with_view: None,
        }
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
    cx.set_global(AppState::new());
}

pub fn state(cx: &App) -> &AppState {
    cx.global::<AppState>()
}

pub fn state_mut(cx: &mut App) -> &mut AppState {
    cx.global_mut::<AppState>()
}
