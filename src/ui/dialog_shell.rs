//! Shared per-dialog shell: root focus handle, title sync, and the one-time
//! close/focus setup every dialog runs on its first frame.
//!
//! Dialogs embed one `DialogShell` instead of carrying `focus_handle` /
//! `first_frame` / `applied_language` / `applied_title` fields and repeating
//! the first-frame ceremony in every `render`.

use gpui_kit::{Context, FocusHandle, Window};

/// Per-dialog chrome state shared by every dialog window.
pub struct DialogShell {
    focus_handle: FocusHandle,
    first_frame: bool,
    focus_requested: bool,
    applied_language: String,
    applied_title: &'static str,
}

impl DialogShell {
    pub fn new<T: 'static>(cx: &mut Context<T>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            first_frame: true,
            focus_requested: true,
            applied_language: crate::i18n::language(),
            applied_title: "",
        }
    }

    /// The dialog root's focus handle, for `track_focus` and text fields.
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// Ask the next frame to focus the dialog root again (a reused dialog
    /// showing new content, e.g. a retargeted prompt or message).
    pub fn request_focus(&mut self) {
        self.focus_requested = true;
    }

    /// Keep the native title in step with the UI language for a fixed key.
    pub fn sync_title(&mut self, window: &mut Window, key: &'static str) {
        crate::ui::window::sync_dialog_title(window, &mut self.applied_language, key);
    }

    /// [`Self::sync_title`] for a title key that can change between frames
    /// ("Crop" / "Preview", "Delete" / "Replace"): both the language and the
    /// key are compared before touching the native window.
    pub fn sync_title_with(&mut self, window: &mut Window, key: &'static str) {
        crate::ui::window::sync_dialog_title_with(
            window,
            &mut self.applied_language,
            &mut self.applied_title,
            key,
        );
    }

    /// First-frame setup shared by every dialog: install the native close
    /// handler (routing the close button through `on_close`), configure the
    /// dialog window, focus the root once, and honour a pending
    /// [`Self::request_focus`].
    ///
    /// Returns true on the dialog's first frame so callers can run any extra
    /// one-time setup in the same place.
    pub fn begin<T: 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<T>,
        on_close: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    ) -> bool {
        let first = self.first_frame;
        if first {
            self.first_frame = false;
            crate::ui::window::install_dialog_close(window, cx, on_close);
        }
        if self.focus_requested {
            self.focus_requested = false;
            window.focus(&self.focus_handle, cx);
        }
        first
    }

    /// [`Self::begin`] for dialogs whose close button needs no teardown beyond
    /// hiding the window.
    pub fn begin_hide_on_close<T: 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<T>,
    ) -> bool {
        self.begin(window, cx, |_, window, _| {
            crate::ui::window::hide_window(window);
        })
    }
}
