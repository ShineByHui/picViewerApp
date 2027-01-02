//! Mode-scoped action helpers for the main window.
//!
//! The policy table itself lives in `crate::action_scope` (pure core logic);
//! this module resolves the live UI mode and the target path for handlers.
//! Menus use the matching [`crate::app_state::CommandState::action_allowed`]
//! so the greyed-out state and the runtime guard always agree.

use std::path::PathBuf;

use crate::action_scope::{ActionClass, ActionScope, UiMode, action_scope};

use super::MainWindow;

impl MainWindow {
    /// Surface currently in front of the viewer. Culling takes precedence over
    /// the gallery grid (entering culling closes the grid).
    pub(super) fn ui_mode(&self) -> UiMode {
        if self.culling.active {
            UiMode::Culling
        } else if self.gallery.active {
            UiMode::Gallery
        } else {
            UiMode::Viewer
        }
    }

    /// Whether commands of `class` may run in the current mode.
    pub(super) fn action_allowed(&self, class: ActionClass) -> bool {
        action_scope(self.ui_mode(), class) != ActionScope::Blocked
    }

    /// Target of path-level commands (delete, rename, reveal, Open With): the
    /// gallery's highlighted tile while the grid is open, otherwise the
    /// viewer's current file. `None` when the mode blocks them or no file is
    /// open.
    pub(super) fn path_action_target(&self) -> Option<PathBuf> {
        match action_scope(self.ui_mode(), ActionClass::PathFile) {
            ActionScope::GallerySelection => self.gallery_selected_path(),
            ActionScope::Current => self.session.file_path_owned(),
            ActionScope::Blocked => None,
        }
    }
}
