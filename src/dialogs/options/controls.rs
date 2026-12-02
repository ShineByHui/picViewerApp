use super::{
    FluentBuilder, IntoElement, ParentElement, SelectId, Styled, combo_popup_max_height,
    ui_widgets_select,
};
use crate::theme::Palette;
use crate::ui::menu::{DropdownClose, DropdownSelect};
use crate::ui::{menu, widgets};
use gpui_kit::{AnyElement, Context, SharedString, div, px};
use std::rc::Rc;
use std::sync::Arc;

impl super::OptionsDialog {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn combo(
        &mut self,
        cx: &mut Context<Self>,
        palette: Palette,
        id: &'static str,
        select_id: SelectId,
        labels: Arc<[SharedString]>,
        current: usize,
        enabled: bool,
        width: f32,
    ) -> AnyElement {
        let is_open = self.open_select == Some(select_id);
        let select = ui_widgets_select(
            cx,
            id,
            labels.clone(),
            current,
            enabled,
            width,
            palette,
            is_open,
            select_id,
        );
        // Keep the popup inside the dialog: the language list alone is taller
        // than the window, and anything past the window edge is unreachable.
        let max_height = combo_popup_max_height(self.viewport_height);
        let scroll = self.select_scroll.clone();

        let wrapper =
            div()
                .relative()
                .w(px(width))
                .child(select)
                .when(is_open && enabled, |this| {
                    let select_cb: DropdownSelect<Self> =
                        Rc::new(move |this, index, _window, cx| {
                            this.apply_select(select_id, index, cx);
                        });
                    let close_cb: DropdownClose<Self> = Rc::new(move |this, _window, cx| {
                        this.open_select = None;
                        this.select_scroll = None;
                        cx.notify();
                    });
                    this.child(menu::dropdown(
                        cx,
                        format!("options-dropdown-{id}"),
                        labels,
                        current,
                        width,
                        widgets::ROW_HEIGHT + 3.,
                        max_height,
                        palette,
                        select_cb,
                        close_cb,
                        scroll,
                    ))
                });
        wrapper.into_any_element()
    }
}
