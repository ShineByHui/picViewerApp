use super::numeric::NumericTarget;
use super::{IntoElement, ParentElement, SelectId, Styled};
use crate::settings::{COLOR_SPACE_MODES, CROP_MODES, SCROLL_ZOOM_MODES};
use crate::theme::Palette;
use crate::ui::widgets;
use gpui_kit::{AnyElement, Context, div, px};

impl super::OptionsDialog {
    pub(super) fn render_image_page(
        &mut self,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let filtering = self.draft.filtering_enabled;
        let scaling = self.draft.scaling_enabled;
        let scaling_two = self.draft.scaling_two_enabled;

        let mut scaling_checks = div().flex().flex_col().gap(px(1.));
        scaling_checks = scaling_checks
            .child(widgets::checkbox(
                cx,
                "options-filtering",
                "Bilinear filtering",
                filtering,
                true,
                palette,
                |this, _window, cx| {
                    this.draft.filtering_enabled = !this.draft.filtering_enabled;
                    cx.notify();
                },
            ))
            .child(widgets::checkbox(
                cx,
                "options-scaling",
                "Image scaling",
                scaling,
                true,
                palette,
                |this, _window, cx| {
                    this.draft.scaling_enabled = !this.draft.scaling_enabled;
                    cx.notify();
                },
            ))
            .child(widgets::checkbox(
                cx,
                "options-scaling-two",
                "Scaling above window size",
                scaling_two,
                scaling,
                palette,
                |this, _window, cx| {
                    this.draft.scaling_two_enabled = !this.draft.scaling_two_enabled;
                    cx.notify();
                },
            ));
        let scaling_row = div()
            .flex()
            .items_start()
            .w_full()
            .py(px(2.))
            .child(widgets::form_label("Scaling:", palette, true))
            .child(div().flex_1().child(scaling_checks));

        let scale_spin = self.numeric_spin(
            cx,
            palette,
            NumericTarget::Zoom,
            "options-scale-factor",
            "options-scale-factor-value",
            "%",
            72.,
            true,
        );

        let scroll_zoom = self.draft.scroll_zoom as usize;
        let scroll_combo = self.combo(
            cx,
            palette,
            "scroll-zoom",
            SelectId::ScrollZoom,
            Self::select_labels(SCROLL_ZOOM_MODES),
            scroll_zoom,
            true,
            185.,
        );

        let crop_mode = self.draft.crop_mode as usize;
        let crop_combo = self.combo(
            cx,
            palette,
            "crop-mode",
            SelectId::CropMode,
            Self::select_labels(CROP_MODES),
            crop_mode,
            true,
            200.,
        );

        let color_space = self.draft.color_space_conversion as usize;
        let color_combo = self.combo(
            cx,
            palette,
            "color-space",
            SelectId::ColorSpace,
            Self::select_labels(COLOR_SPACE_MODES),
            color_space,
            true,
            200.,
        );

        let mut page = div().flex().flex_col().gap(px(4.));
        page = page.child(scaling_row);
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row("Zoom amount:", scale_spin, palette));
        page = page.child(widgets::form_row(
            "Scrolling behavior:",
            scroll_combo,
            palette,
        ));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-cursor-zoom",
            "Zoom towards cursor",
            self.draft.cursor_zoom,
            true,
            palette,
            |this, _window, cx| {
                this.draft.cursor_zoom = !this.draft.cursor_zoom;
                cx.notify();
            },
        )));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-fractional-zoom",
            "Fractional zooming",
            self.draft.fractional_zoom,
            self.draft.scroll_zoom != 2,
            palette,
            |this, _window, cx| {
                this.draft.fractional_zoom = !this.draft.fractional_zoom;
                cx.notify();
            },
        )));
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row("On window resize:", crop_combo, palette));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-past-actual-size",
            "Image resizes past actual size",
            self.draft.past_actual_size_enabled,
            true,
            palette,
            |this, _window, cx| {
                this.draft.past_actual_size_enabled = !this.draft.past_actual_size_enabled;
                cx.notify();
            },
        )));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-navigator",
            "Show navigator when zoomed",
            self.draft.navigator_enabled,
            true,
            palette,
            |this, _window, cx| {
                this.draft.navigator_enabled = !this.draft.navigator_enabled;
                cx.notify();
            },
        )));
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row(
            "Color space conversion:",
            color_combo,
            palette,
        ));
        page.into_any_element()
    }
}
