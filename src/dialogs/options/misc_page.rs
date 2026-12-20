use super::SelectId;
use super::controls;
use super::numeric::NumericTarget;
use crate::settings;
use crate::settings::{AFTER_DELETE_MODES, PRELOADING_MODES, SLIDESHOW_DIRECTIONS, SORT_MODES};
use crate::theme::Palette;
use gpui_kit::{AnyElement, Context, Window, div, prelude::*, px};

impl super::OptionsDialog {
    pub(super) fn render_misc_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let language_index = settings::language_index(&self.draft.language);
        let language_combo = self.combo(
            cx,
            window,
            palette,
            "language",
            SelectId::Language,
            Self::language_labels(),
            language_index,
            true,
            240.,
        );

        let sort_mode = self.draft.sort_mode as usize;
        let sort_combo = self.combo(
            cx,
            window,
            palette,
            "sort-mode",
            SelectId::Sort,
            Self::select_labels(SORT_MODES),
            sort_mode,
            true,
            160.,
        );
        let descending = self.draft.sort_descending;
        let order_control = controls::segmented(
            cx,
            window,
            "options-sort-order",
            &["Ascending", "Descending"],
            usize::from(descending),
            true,
            palette,
            |this, index| {
                this.draft.sort_descending = index == 1;
            },
        );
        let sort_control = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(sort_combo)
            .child(order_control)
            .into_any_element();

        let preloading = self.draft.preloading_mode as usize;
        let preloading_combo = self.combo(
            cx,
            window,
            palette,
            "preloading",
            SelectId::Preloading,
            Self::select_labels(PRELOADING_MODES),
            preloading,
            true,
            160.,
        );

        let slideshow_direction = if self.draft.slideshow_reversed { 1 } else { 0 };
        let direction_combo = self.combo(
            cx,
            window,
            palette,
            "slideshow-direction",
            SelectId::SlideshowDirection,
            Self::select_labels(SLIDESHOW_DIRECTIONS),
            slideshow_direction,
            true,
            150.,
        );
        let timer_spin = self.numeric_spin(
            cx,
            window,
            palette,
            NumericTarget::Timer,
            "options-slideshow-timer",
            "options-slideshow-timer-value",
            "sec",
            92.,
            true,
        );
        let timer_default_spin = self.numeric_spin(
            cx,
            window,
            palette,
            NumericTarget::TimerDefault,
            "options-slideshow-timer-default",
            "options-slideshow-timer-default-value",
            "sec",
            92.,
            true,
        );

        let after_delete = self.draft.after_delete as usize;
        let after_delete_combo = self.combo(
            cx,
            window,
            palette,
            "after-delete",
            SelectId::AfterDelete,
            Self::select_labels(AFTER_DELETE_MODES),
            after_delete,
            true,
            160.,
        );

        let general_rows = vec![
            controls::row("Language:", language_combo, palette),
            controls::row("Sort files by:", sort_control, palette),
            controls::row("Preloading:", preloading_combo, palette),
            controls::toggle_row(
                cx,
                window,
                "options-loop-folders",
                "Loop through folders",
                self.draft.loop_folders_enabled,
                true,
                palette,
                |this| {
                    this.draft.loop_folders_enabled = !this.draft.loop_folders_enabled;
                },
            ),
        ];
        let slideshow_rows = vec![
            controls::row("Slideshow direction:", direction_combo, palette),
            controls::row("Slideshow timer:", timer_spin, palette),
            controls::row("Default slideshow seconds:", timer_default_spin, palette),
        ];
        let mut file_rows = vec![
            controls::row("After deletion:", after_delete_combo, palette),
            controls::toggle_row(
                cx,
                window,
                "options-ask-delete",
                "Ask before deleting files",
                self.draft.ask_delete,
                true,
                palette,
                |this| {
                    this.draft.ask_delete = !this.draft.ask_delete;
                },
            ),
            controls::toggle_row(
                cx,
                window,
                "options-mime-detection",
                "Allow MIME content detection",
                self.draft.allow_mime_content_detection,
                true,
                palette,
                |this| {
                    this.draft.allow_mime_content_detection =
                        !this.draft.allow_mime_content_detection;
                },
            ),
            controls::toggle_row(
                cx,
                window,
                "options-save-recents",
                "Save recent files",
                self.draft.save_recents,
                true,
                palette,
                |this| {
                    this.draft.save_recents = !this.draft.save_recents;
                },
            ),
        ];
        if crate::platform::current().show_system_recents_setting() {
            file_rows.push(controls::toggle_row(
                cx,
                window,
                "options-system-recents",
                "Add opened files to system recents",
                self.draft.system_recents,
                self.draft.save_recents,
                palette,
                |this| {
                    this.draft.system_recents = !this.draft.system_recents;
                },
            ));
        }
        file_rows.push(controls::toggle_row(
            cx,
            window,
            "options-skip-hidden",
            "Skip hidden files",
            self.draft.skip_hidden,
            true,
            palette,
            |this| {
                this.draft.skip_hidden = !this.draft.skip_hidden;
            },
        ));

        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .w_full()
            .child(controls::section("General", general_rows, palette))
            .child(controls::section("Slideshow", slideshow_rows, palette))
            .child(controls::section("Files", file_rows, palette))
            .into_any_element()
    }
}
