use super::numeric::NumericTarget;
use super::{IntoElement, ParentElement, SelectId, Styled};
use crate::settings;
use crate::settings::{AFTER_DELETE_MODES, PRELOADING_MODES, SLIDESHOW_DIRECTIONS, SORT_MODES};
use crate::theme::Palette;
use crate::ui::widgets;
use gpui_kit::{AnyElement, Context, div, px};

impl super::OptionsDialog {
    pub(super) fn render_misc_page(
        &mut self,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let language_index = settings::language_index(&self.draft.language);
        let language_combo = self.combo(
            cx,
            palette,
            "language",
            SelectId::Language,
            Self::language_labels(),
            language_index,
            true,
            262.,
        );

        let sort_mode = self.draft.sort_mode as usize;
        let sort_combo = self.combo(
            cx,
            palette,
            "sort-mode",
            SelectId::Sort,
            Self::select_labels(SORT_MODES),
            sort_mode,
            true,
            185.,
        );
        let descending = self.draft.sort_descending;
        let order_radios = div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(widgets::radio(
                cx,
                "options-ascending",
                "Ascending",
                !descending,
                true,
                palette,
                |this, _window, cx| {
                    this.draft.sort_descending = false;
                    cx.notify();
                },
            ))
            .child(widgets::radio(
                cx,
                "options-descending",
                "Descending",
                descending,
                true,
                palette,
                |this, _window, cx| {
                    this.draft.sort_descending = true;
                    cx.notify();
                },
            ));

        let preloading = self.draft.preloading_mode as usize;
        let preloading_combo = self.combo(
            cx,
            palette,
            "preloading",
            SelectId::Preloading,
            Self::select_labels(PRELOADING_MODES),
            preloading,
            true,
            185.,
        );

        let slideshow_direction = if self.draft.slideshow_reversed { 1 } else { 0 };
        let direction_combo = self.combo(
            cx,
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
            palette,
            NumericTarget::Timer,
            "options-slideshow-timer",
            "options-slideshow-timer-value",
            "sec",
            82.,
            true,
        );
        let timer_default_spin = self.numeric_spin(
            cx,
            palette,
            NumericTarget::TimerDefault,
            "options-slideshow-timer-default",
            "options-slideshow-timer-default-value",
            "sec",
            82.,
            true,
        );

        let after_delete = self.draft.after_delete as usize;
        let after_delete_combo = self.combo(
            cx,
            palette,
            "after-delete",
            SelectId::AfterDelete,
            Self::select_labels(AFTER_DELETE_MODES),
            after_delete,
            true,
            160.,
        );

        let mut page = div().flex().flex_col().gap(px(4.));
        page = page.child(widgets::form_row("Language:", language_combo, palette));
        page = page.child(widgets::form_row("Sort files by:", sort_combo, palette));
        page = page.child(widgets::form_row_control(order_radios.into_any_element()));
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row("Preloading:", preloading_combo, palette));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-loop-folders",
            "Loop through folders",
            self.draft.loop_folders_enabled,
            true,
            palette,
            |this, _window, cx| {
                this.draft.loop_folders_enabled = !this.draft.loop_folders_enabled;
                cx.notify();
            },
        )));
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row(
            "Slideshow direction:",
            direction_combo,
            palette,
        ));
        page = page.child(widgets::form_row("Slideshow timer:", timer_spin, palette));
        page = page.child(widgets::form_row(
            "Default slideshow seconds:",
            timer_default_spin,
            palette,
        ));
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row(
            "After deletion:",
            after_delete_combo,
            palette,
        ));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-ask-delete",
            "Ask before deleting files",
            self.draft.ask_delete,
            true,
            palette,
            |this, _window, cx| {
                this.draft.ask_delete = !this.draft.ask_delete;
                cx.notify();
            },
        )));
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-mime-detection",
            "Allow MIME content detection",
            self.draft.allow_mime_content_detection,
            true,
            palette,
            |this, _window, cx| {
                this.draft.allow_mime_content_detection = !this.draft.allow_mime_content_detection;
                cx.notify();
            },
        )));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-save-recents",
            "Save recent files",
            self.draft.save_recents,
            true,
            palette,
            |this, _window, cx| {
                this.draft.save_recents = !this.draft.save_recents;
                cx.notify();
            },
        )));
        if crate::platform::current().show_system_recents_setting() {
            page = page.child(widgets::form_row_control(widgets::checkbox(
                cx,
                "options-system-recents",
                "Add opened files to system recents",
                self.draft.system_recents,
                self.draft.save_recents,
                palette,
                |this, _window, cx| {
                    this.draft.system_recents = !this.draft.system_recents;
                    cx.notify();
                },
            )));
        }
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-skip-hidden",
            "Skip hidden files",
            self.draft.skip_hidden,
            true,
            palette,
            |this, _window, cx| {
                this.draft.skip_hidden = !this.draft.skip_hidden;
                cx.notify();
            },
        )));
        page.into_any_element()
    }
}
