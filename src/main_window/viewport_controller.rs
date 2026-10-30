use super::*;

/// Viewport transform, drag state and hit-testing for one window.
#[derive(Default)]
pub(super) struct ViewportController {
    pub(super) view: ViewState,
    pub(super) drag: Option<DragState>,
}
