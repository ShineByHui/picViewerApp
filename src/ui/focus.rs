//! Generic keyboard-focus helpers shared by self-drawn controls.
//!
//! Focus modality (keyboard vs pointer), per-element keyed focus handles, and
//! the Tab-stop scroll bookkeeping used to reveal focused controls inside
//! scrollable pages. These started life in the Settings dialog's controls and
//! are now available to every custom control.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::{Context, Div, ElementId, FocusHandle, Pixels, ScrollHandle, Window, point, px};

use crate::theme::Palette;

/// Palette colors are opaque `0xRRGGBB`; `rgba` expects a trailing alpha byte.
pub fn opaque(color: u32) -> u32 {
    (color << 8) | 0xFF
}

/// Focus ring color: the accent while focused, fully transparent otherwise,
/// so every focusable control reserves the same 2px ring without shifting
/// layout when focus moves.
pub fn ring_color(focused: bool, palette: Palette) -> u32 {
    if focused {
        opaque(palette.control_border_focus)
    } else {
        0
    }
}

thread_local! {
    /// Whether focus was last moved by the keyboard. GPUI's
    /// `last_input_was_keyboard()` flips to `Mouse` on a mere pointer *move*,
    /// which made the ring vanish under a resting cursor even though focus had
    /// not changed — Tab then appeared to jump somewhere invisible. Only a
    /// real pointer press hands navigation back to the mouse.
    static KEYBOARD_NAV: Cell<bool> = const { Cell::new(false) };
}

/// Focus just moved by keyboard (Tab / Shift+Tab): keep the ring visible
/// until a pointer press takes over.
pub fn mark_keyboard_nav() {
    KEYBOARD_NAV.with(|state| state.set(true));
}

/// A pointer press took over: the ring would read as a stuck outline, so
/// hide it until the keyboard moves focus again.
pub fn mark_pointer_nav() {
    KEYBOARD_NAV.with(|state| state.set(false));
}

/// Forget the modality, e.g. when the dialog is reopened.
pub fn reset_nav_modality() {
    KEYBOARD_NAV.with(|state| state.set(false));
}

/// Whether a control should draw its focus ring: it holds focus and the
/// keyboard is what moved focus there. Mouse clicks focus controls too, but
/// painting the ring there reads as a stuck outline (and doubled with an
/// open combo's accent border), so only Tab/keyboard navigation shows it.
pub fn focus_visible(focus: &FocusHandle, window: &Window) -> bool {
    focus.is_focused(window) && KEYBOARD_NAV.with(Cell::get)
}

/// Per-element focus handle backed by GPUI's keyed element state, so a
/// control keeps the same handle across frames without the dialog storing
/// every row's handle itself.
pub fn keyed_focus<T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    key: ElementId,
) -> FocusHandle {
    window
        .use_keyed_state(key, cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone()
}

/// One tab stop of the scrollable page, with the vertical extent GPUI laid it
/// out at this frame.
struct TabSpan {
    focus: FocusHandle,
    span: Rc<RefCell<Option<(Pixels, Pixels)>>>,
}

thread_local! {
    /// Tab stops drawn inside the scrollable page this frame.
    static TAB_SPANS: RefCell<Vec<TabSpan>> = const { RefCell::new(Vec::new()) };
    /// Whether controls built from now on belong to the scrollable page. The
    /// tab pills, the bottom bar and overlays sit outside it, so Tab must
    /// never try to scroll them into view.
    static TRACK_SPANS: Cell<bool> = const { Cell::new(false) };
}

/// Start collecting the tab stops of a frame's scrollable page.
pub fn begin_tab_spans() {
    TAB_SPANS.with(|spans| spans.borrow_mut().clear());
    TRACK_SPANS.with(|tracking| tracking.set(true));
}

/// Stop collecting: everything built from here on is outside the page.
pub fn end_tab_spans() {
    TRACK_SPANS.with(|tracking| tracking.set(false));
}

/// Record a tab stop's vertical extent, in window coordinates, on every frame.
///
/// Call before `.id()`: `on_children_prepainted` lives on `Div`, not on the
/// stateful element `.id()` returns. The extent is the union of the children,
/// which is the control minus its focus ring padding — close enough to decide
/// whether Tab has to scroll.
pub fn track_tab_span(focus: &FocusHandle, element: Div) -> Div {
    if !TRACK_SPANS.with(Cell::get) {
        return element;
    }
    let span = Rc::new(RefCell::new(None));
    TAB_SPANS.with(|spans| {
        spans.borrow_mut().push(TabSpan {
            focus: focus.clone(),
            span: span.clone(),
        })
    });
    element.on_children_prepainted(move |bounds, _window, _cx| {
        // `Window::layout_bounds` already adds the accumulated element offset,
        // so these are window coordinates. Adding `element_offset()` again
        // would count the page's scroll offset twice and make every control
        // look `|offset|` higher than it is, so a stop below the fold reads as
        // already visible and never scrolls into view.
        let mut extent: Option<(Pixels, Pixels)> = None;
        for bounds in bounds {
            let top = bounds.top();
            let bottom = bounds.bottom();
            extent = Some(match extent {
                Some((t, b)) => (t.min(top), b.max(bottom)),
                None => (top, bottom),
            });
        }
        *span.borrow_mut() = extent;
    })
}

/// Space kept between a revealed control and the top of the page viewport, so
/// the focus ring and the card edge are not flush against it.
const REVEAL_MARGIN_TOP: f32 = 8.;
/// The page draws a fade over its last rows, so keep a bigger gap at the
/// bottom than at the top.
const REVEAL_MARGIN_BOTTOM: f32 = 24.;

/// Scroll `handle` by the smallest amount that brings the focused tab stop
/// fully into view. Returns whether the page had to move.
pub fn reveal_focused(handle: &ScrollHandle, focused: &FocusHandle) -> bool {
    let extent = TAB_SPANS.with(|spans| {
        let spans = spans.borrow();
        let span = spans.iter().find(|span| span.focus == *focused)?;
        *span.span.borrow()
    });
    let Some((top, bottom)) = extent else {
        return false;
    };
    let viewport = handle.bounds();
    // Reveal the top first: a control taller than the viewport can only ever
    // show its start.
    let delta = if top < viewport.top() + px(REVEAL_MARGIN_TOP) {
        top - viewport.top() - px(REVEAL_MARGIN_TOP)
    } else if bottom > viewport.bottom() - px(REVEAL_MARGIN_BOTTOM) {
        bottom - viewport.bottom() + px(REVEAL_MARGIN_BOTTOM)
    } else {
        return false;
    };
    // The offset maps content coordinates to window coordinates, so moving
    // the content up by `delta` subtracts it. GPUI clamps to the scroll range
    // when the next frame is laid out.
    let offset = handle.offset();
    handle.set_offset(point(offset.x, offset.y - delta));
    true
}
