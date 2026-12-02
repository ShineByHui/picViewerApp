//! Folder navigation: previous/next/first/last/random.

use super::MainWindow;
use crate::app_state;
use crate::folder::Folder;
use gpui_kit::Context;

impl MainWindow {
    /// Move the folder cursor and open the neighbouring file. Returns false
    /// when there is nowhere to go (end of the folder without looping), which
    /// is how the slideshow knows to stop.
    pub(super) fn step_file(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let loop_enabled = app_state::state(cx).settings().loop_folders_enabled;
        let path = self
            .session
            .folder
            .as_mut()
            .and_then(|folder| folder.step(delta, loop_enabled));
        match path {
            Some(path) => {
                self.open_path(path, false, cx);
                true
            }
            None => false,
        }
    }

    pub(super) fn go_first(&mut self, cx: &mut Context<Self>) {
        let path = self.session.folder.as_mut().and_then(Folder::first);
        if let Some(path) = path {
            self.open_path(path, false, cx);
        }
    }

    pub(super) fn go_last(&mut self, cx: &mut Context<Self>) {
        let path = self.session.folder.as_mut().and_then(Folder::last);
        if let Some(path) = path {
            self.open_path(path, false, cx);
        }
    }

    pub(super) fn go_random(&mut self, cx: &mut Context<Self>) {
        let path = self.session.folder.as_mut().and_then(Folder::random);
        if let Some(path) = path {
            self.open_path(path, false, cx);
        }
    }
}
