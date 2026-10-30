use super::*;

/// Native window chrome: titlebar, represented file, geometry and menu bar.
pub(super) struct WindowChrome {
    /// The menu bar dropdown that is open, if any (Windows/Linux only).
    pub(super) menu_bar: Option<menu_bar::MenuBarState>,
    /// Laid-out bounds of the menu bar labels, captured during prepaint.
    pub(super) menu_bar_bounds: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    pub(super) applied_hide_titlebar: Option<bool>,
    pub(super) applied_represented: Option<Option<PathBuf>>,
    pub(super) pending_geometry: Option<crate::settings::WindowGeometry>,
    pub(super) geometry_save_task: Option<Task<()>>,
    pub(super) last_window_bounds: Option<(f32, f32, f32, f32)>,
    pub(super) pending_window_resize: bool,
    pub(super) first_image_loaded: bool,
    pub(super) launched_with_image: bool,
    pub(super) resize_suppressed: bool,
    pub(super) first_frame: bool,
    pub(super) applied_dark_mode: Option<bool>,
    pub(super) window_title_key: Option<WindowTitleKey>,
}

impl Default for WindowChrome {
    fn default() -> Self {
        Self {
            menu_bar: None,
            menu_bar_bounds: Rc::new(RefCell::new(Vec::new())),
            applied_hide_titlebar: None,
            applied_represented: None,
            pending_geometry: None,
            geometry_save_task: None,
            last_window_bounds: None,
            pending_window_resize: false,
            first_image_loaded: false,
            launched_with_image: false,
            resize_suppressed: false,
            first_frame: true,
            applied_dark_mode: None,
            window_title_key: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_starts_on_first_frame() {
        let chrome = WindowChrome::default();
        assert!(chrome.first_frame);
        assert!(!chrome.launched_with_image);
        assert!(chrome.menu_bar_bounds.borrow().is_empty());
    }
}
