use super::SelectId;
use super::controls;
use super::numeric::NumericTarget;
use crate::settings::{COLOR_SPACE_MODES, CROP_MODES, SCROLL_ZOOM_MODES};
use crate::theme::Palette;
use gpui_kit::{AnyElement, Context, Window, div, prelude::*, px};

impl super::OptionsDialog {
    pub(super) fn render_image_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let scale_spin = self.numeric_spin(
            cx,
            window,
            palette,
            NumericTarget::Zoom,
            "options-scale-factor",
            "options-scale-factor-value",
            "%",
            84.,
            true,
        );
        let scroll_zoom = self.draft.scroll_zoom as usize;
        let scroll_combo = self.combo(
            cx,
            window,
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
            window,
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
            window,
            palette,
            "color-space",
            SelectId::ColorSpace,
            Self::select_labels(COLOR_SPACE_MODES),
            color_space,
            true,
            200.,
        );

        let scaling_rows = vec![
            controls::toggle_row(
                cx,
                window,
                "options-filtering",
                "Bilinear filtering",
                self.draft.filtering_enabled,
                true,
                palette,
                |this| {
                    this.draft.filtering_enabled = !this.draft.filtering_enabled;
                },
            ),
            controls::toggle_row(
                cx,
                window,
                "options-scaling",
                "Image scaling",
                self.draft.scaling_enabled,
                true,
                palette,
                |this| {
                    this.draft.scaling_enabled = !this.draft.scaling_enabled;
                },
            ),
            controls::toggle_row(
                cx,
                window,
                "options-scaling-two",
                "Scaling above window size",
                self.draft.scaling_two_enabled,
                self.draft.scaling_enabled,
                palette,
                |this| {
                    this.draft.scaling_two_enabled = !this.draft.scaling_two_enabled;
                },
            ),
            controls::row("Zoom amount:", scale_spin, palette),
            controls::row("Scrolling behavior:", scroll_combo, palette),
            controls::toggle_row(
                cx,
                window,
                "options-cursor-zoom",
                "Zoom towards cursor",
                self.draft.cursor_zoom,
                true,
                palette,
                |this| {
                    this.draft.cursor_zoom = !this.draft.cursor_zoom;
                },
            ),
            controls::toggle_row(
                cx,
                window,
                "options-fractional-zoom",
                "Fractional zooming",
                self.draft.fractional_zoom,
                self.draft.scroll_zoom != 2,
                palette,
                |this| {
                    this.draft.fractional_zoom = !this.draft.fractional_zoom;
                },
            ),
        ];
        let window_rows = vec![
            controls::row("On window resize:", crop_combo, palette),
            controls::toggle_row(
                cx,
                window,
                "options-past-actual-size",
                "Image resizes past actual size",
                self.draft.past_actual_size_enabled,
                true,
                palette,
                |this| {
                    this.draft.past_actual_size_enabled = !this.draft.past_actual_size_enabled;
                },
            ),
            controls::toggle_row(
                cx,
                window,
                "options-navigator",
                "Show navigator when zoomed",
                self.draft.navigator_enabled,
                true,
                palette,
                |this| {
                    this.draft.navigator_enabled = !this.draft.navigator_enabled;
                },
            ),
        ];
        let color_rows = vec![controls::row(
            "Color space conversion:",
            color_combo,
            palette,
        )];

        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .w_full()
            .child(controls::section("Scaling", scaling_rows, palette))
            .child(controls::section("Window", window_rows, palette))
            .child(controls::section("Color", color_rows, palette))
            .into_any_element()
    }
}
