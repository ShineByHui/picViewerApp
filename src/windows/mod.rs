//! Application shell: window lifecycle, dialogs and app wiring.
//!
//! This module is named after the windows it manages; OS-specific code lives in
//! `platform/windows.rs`.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, Entity, PathPromptOptions, TitlebarOptions,
    WindowBounds, WindowKind, WindowOptions, http_client::AsyncBody, point, px, size,
};

use crate::{
    actions, app_menu,
    app_state::{self, AppState},
    dialogs::{
        about::AboutDialog, crop::CropWindow, export::ExportDialog, message::MessageDialog,
        open_with::OpenWithDialog, options::OptionsDialog, progress::ProgressDialog,
        prompt::PromptDialog, welcome::WelcomeDialog,
    },
    errors::PlatformError,
    main_window::MainWindow,
};

mod dialogs;
mod downloads;
mod exports;
mod file_ops;
mod global_actions;
mod main_windows;
mod startup;

use dialogs::*;

pub use dialogs::open_about_window;
pub use dialogs::open_alert;
pub use dialogs::open_alert_with_link;
pub use dialogs::open_crop_window;
pub use dialogs::open_delete_confirmation;
pub use dialogs::open_export_window;
pub use dialogs::open_open_url_window;
pub use dialogs::open_open_with_window;
pub use dialogs::open_options_window;
pub use dialogs::open_overwrite_confirmation;
pub use dialogs::open_rename_window;
pub use dialogs::open_replace_confirmation;
pub use dialogs::open_welcome_window;
pub use downloads::open_url;
pub use exports::ExportCompletion;
pub use exports::start_export;
pub use file_ops::choose_open_with_app;
pub use file_ops::open_file_dialog;
pub use file_ops::perform_delete;
pub use file_ops::perform_rename;
pub use global_actions::rebind_keys;
pub use global_actions::register_global_actions;
pub use main_windows::active_main_view;
pub use main_windows::aim_main_view;
pub use main_windows::clear_dialog_blockers;
pub use main_windows::dialog_directory;
pub use main_windows::empty_main_view;
pub use main_windows::entity_is_alive;
pub use main_windows::focus_main_window;
pub use main_windows::is_main_window;
pub use main_windows::mark_dialog_blocker;
pub use main_windows::open_main_window;
pub use main_windows::open_recent;
pub use main_windows::prune_main_windows;
pub use main_windows::refresh_menus;
pub use main_windows::remember_dialog_directory;
pub use main_windows::reopen_main_window;
pub use main_windows::reveal_main_window_if_needed;
pub use main_windows::save_active_window_geometry;
pub use main_windows::save_dialog_directory;
pub use main_windows::set_crop_active;
pub use main_windows::set_crop_review;
pub use main_windows::view_for_image_path;
pub use startup::run;
