//! Mode-scoped action policy.
//!
//! Single-file commands mean different things depending on which surface is in
//! front of the viewer: the plain viewer (including the compare panes) edits
//! the current document, the gallery grid overlays it while keeping its own
//! highlighted tile, and culling is a review-only pass that must not touch
//! files at all. This table is the single place that decides, for each UI mode
//! and class of command, what the command targets or whether it is blocked;
//! the window handlers and every menu (in-window, context, native) all consult
//! it instead of checking `gallery.active` / `culling.active` on their own.

/// Which UI surface of the window is in front.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiMode {
    /// Single-image viewer, including the two-pane compare layout.
    Viewer,
    /// Thumbnail grid overlay.
    Gallery,
    /// Selection review mode with the right-hand decision lists.
    Culling,
}

/// Behavioural class of a single-window command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionClass {
    /// Works on the decoded document or its pixels: crop, rotate, mirror,
    /// flip, export, copy image, file info, reload, animation controls.
    Document,
    /// Walks the folder: first/previous/next/last/random file, slideshow.
    Navigation,
    /// Changes the displayed zoom: zoom in/out, reset, original size.
    Zoom,
    /// Operates on one file's path: delete, rename, reveal, Open With.
    PathFile,
    /// Restores the last trashed file (Undo).
    TrashHistory,
    /// Application and window commands: open, paste, find file, settings,
    /// new/close window, quit, settings toggles.
    Global,
}

/// Where a command acts, or that the mode blocks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionScope {
    /// Runs against the viewer's current file/document.
    Current,
    /// Runs against the gallery's highlighted tile.
    GallerySelection,
    /// Disabled in this mode.
    Blocked,
}

/// Resolve the scope of `class` while `mode` is in front.
pub fn action_scope(mode: UiMode, class: ActionClass) -> ActionScope {
    use ActionClass::*;
    match class {
        Global => ActionScope::Current,
        Document | Navigation => match mode {
            UiMode::Viewer => ActionScope::Current,
            UiMode::Gallery | UiMode::Culling => ActionScope::Blocked,
        },
        // Culling still lets the reviewer inspect the current frame at
        // 100% / zoomed; the gallery overlay hides the viewer, so it blocks.
        Zoom => match mode {
            UiMode::Gallery => ActionScope::Blocked,
            UiMode::Viewer | UiMode::Culling => ActionScope::Current,
        },
        PathFile => match mode {
            UiMode::Viewer => ActionScope::Current,
            UiMode::Gallery => ActionScope::GallerySelection,
            UiMode::Culling => ActionScope::Blocked,
        },
        TrashHistory => match mode {
            UiMode::Culling => ActionScope::Blocked,
            UiMode::Viewer | UiMode::Gallery => ActionScope::Current,
        },
    }
}

/// Convenience predicate for menus and guards.
pub fn action_allowed(mode: UiMode, class: ActionClass) -> bool {
    action_scope(mode, class) != ActionScope::Blocked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_allows_everything_against_the_current_image() {
        for class in [
            ActionClass::Document,
            ActionClass::Navigation,
            ActionClass::Zoom,
            ActionClass::PathFile,
            ActionClass::TrashHistory,
            ActionClass::Global,
        ] {
            assert_eq!(
                action_scope(UiMode::Viewer, class),
                ActionScope::Current,
                "{class:?} in the viewer"
            );
        }
    }

    #[test]
    fn gallery_redirects_path_commands_to_the_selection_and_blocks_viewer_commands() {
        assert_eq!(
            action_scope(UiMode::Gallery, ActionClass::PathFile),
            ActionScope::GallerySelection
        );
        // Restoring a deleted file is history, not tied to the grid tile.
        assert_eq!(
            action_scope(UiMode::Gallery, ActionClass::TrashHistory),
            ActionScope::Current
        );
        for class in [
            ActionClass::Document,
            ActionClass::Navigation,
            ActionClass::Zoom,
        ] {
            assert_eq!(
                action_scope(UiMode::Gallery, class),
                ActionScope::Blocked,
                "{class:?} in the gallery"
            );
        }
    }

    #[test]
    fn culling_blocks_file_and_document_commands_but_keeps_zoom_and_global_ones() {
        for class in [
            ActionClass::Document,
            ActionClass::Navigation,
            ActionClass::PathFile,
            ActionClass::TrashHistory,
        ] {
            assert_eq!(
                action_scope(UiMode::Culling, class),
                ActionScope::Blocked,
                "{class:?} in culling"
            );
        }
        assert_eq!(
            action_scope(UiMode::Culling, ActionClass::Zoom),
            ActionScope::Current
        );
        assert_eq!(
            action_scope(UiMode::Culling, ActionClass::Global),
            ActionScope::Current
        );
    }

    #[test]
    fn global_commands_are_never_blocked() {
        for mode in [UiMode::Viewer, UiMode::Gallery, UiMode::Culling] {
            assert!(action_allowed(mode, ActionClass::Global));
        }
    }
}
