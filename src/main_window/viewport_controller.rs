use super::*;

/// Viewport transform, drag state and hit-testing for one window.
#[derive(Default)]
pub(super) struct ViewportController {
    pub(super) view: ViewState,
    pub(super) drag: Option<DragState>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_starts_without_drag() {
        let viewport = ViewportController::default();
        assert!(viewport.drag.is_none());
        assert_eq!(viewport.view.scale, 1.0);
    }
}
