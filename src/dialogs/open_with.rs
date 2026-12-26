//! qView's "Open With" application picker.

use std::{path::PathBuf, sync::Arc};

use gpui_kit::{
    Context, FocusHandle, KeyDownEvent, RenderImage, Window, div, img, prelude::*, px, rgb,
};

use crate::{
    i18n,
    platform::OpenWithApp,
    theme::{MATERIAL_ICONS, Palette},
    ui::widgets,
};

pub struct OpenWithDialog {
    apps: Vec<OpenWithApp>,
    /// 32px application icons, parallel to `apps`.
    icons: Vec<Option<Arc<RenderImage>>>,
    target: Option<PathBuf>,
    selected: usize,
    focus_handle: FocusHandle,
    first_frame: bool,
    applied_language: String,
    focus_requested: bool,
}

impl OpenWithDialog {
    pub fn reset(&mut self, apps: Vec<OpenWithApp>, target: PathBuf, cx: &mut Context<Self>) {
        self.icons = icons_for(&apps);
        self.apps = apps;
        self.target = Some(target);
        self.selected = 0;
        self.focus_requested = true;
        cx.notify();
    }

    /// Whether this picker is already listing apps for `path`.
    pub fn is_for_path(&self, path: &std::path::Path) -> bool {
        self.target.as_deref() == Some(path)
    }

    pub fn new(apps: Vec<OpenWithApp>, target: PathBuf, cx: &mut Context<Self>) -> Self {
        let icons = icons_for(&apps);
        Self {
            apps,
            icons,
            target: Some(target),
            selected: 0,
            focus_handle: cx.focus_handle(),
            first_frame: true,
            applied_language: crate::i18n::language(),
            focus_requested: true,
        }
    }

    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(app) = self.apps.get(self.selected) else {
            return;
        };
        let Some(target) = self.target.clone() else {
            return;
        };
        if let Err(error) = crate::platform::current().open_with(&target, &app.path) {
            crate::windows::open_alert(cx, crate::ui::error_text::file_op_message(&error));
        } else {
            crate::ui::window::hide_window(window);
        }
    }

    fn choose_other(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        crate::windows::choose_open_with_app(cx, target);
        crate::ui::window::hide_window(window);
    }
}

impl gpui_kit::Render for OpenWithDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::ui::window::sync_dialog_title(window, &mut self.applied_language, "Open With");
        if self.first_frame {
            self.first_frame = false;
            crate::ui::window::install_hide_on_close(window, cx);
            crate::ui::window::configure_dialog_window(window);
        }
        if self.focus_requested {
            self.focus_requested = false;
            window.focus(&self.focus_handle, cx);
        }
        let palette = Palette::for_window(window);
        let mut list = div()
            .id("open-with-list")
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .rounded(px(4.))
            .border_1()
            .border_color(rgb(palette.table_border))
            .bg(rgb(palette.control_bg))
            .overflow_y_scroll();

        if self.apps.is_empty() {
            list = list.child(
                div()
                    .p(px(12.))
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_text))
                    .child(i18n::t(
                        "No applications were found. Use Other… to pick one.",
                    )),
            );
        }

        for (index, app) in self.apps.iter().enumerate() {
            let selected = index == self.selected;
            let icon = self.icons.get(index).cloned().flatten();
            list = list.child(
                div()
                    .id(("open-with-row", index as u64))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .h(px(38.))
                    .px(px(9.))
                    .bg(rgb(if selected {
                        palette.selection
                    } else {
                        palette.control_bg
                    }))
                    .text_color(rgb(if selected {
                        palette.on_accent
                    } else {
                        palette.text
                    }))
                    .cursor_pointer()
                    .on_click(
                        cx.listener(move |this, _: &gpui_kit::ClickEvent, _window, cx| {
                            this.selected = index;
                            cx.notify();
                        }),
                    )
                    .child(match icon {
                        Some(icon) => div()
                            .w(px(20.))
                            .h(px(20.))
                            .flex_none()
                            .child(img(icon).w(px(20.)).h(px(20.)))
                            .into_any_element(),
                        None => div()
                            .w(px(20.))
                            .flex_none()
                            .font_family(MATERIAL_ICONS)
                            .text_size(px(20.))
                            .child("\u{e8b6}")
                            .into_any_element(),
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(13.)).child(app.name.clone()))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .opacity(0.7)
                                    .child(app.subtitle.clone()),
                            ),
                    ),
            );
        }

        crate::ui::title_bar::wrap(
            window,
            div()
                .id("open-with-window")
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(palette.window_bg))
                .text_color(rgb(palette.text))
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        crate::ui::window::hide_window(window);
                    } else if event.keystroke.key == "enter" {
                        this.open_selected(window, cx);
                    }
                }))
                .p(px(16.))
                .gap(px(12.))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(palette.text))
                        .child(i18n::t("Choose an application to open the image with:")),
                )
                .child(list)
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(widgets::button(
                            cx,
                            "open-with-other",
                            "Other…",
                            false,
                            true,
                            palette,
                            |this, window, cx| this.choose_other(window, cx),
                        ))
                        .child(widgets::button(
                            cx,
                            "open-with-cancel",
                            "Cancel",
                            false,
                            true,
                            palette,
                            |_this, window, _cx| crate::ui::window::hide_window(window),
                        ))
                        .child(widgets::button(
                            cx,
                            "open-with-open",
                            "Open",
                            true,
                            !self.apps.is_empty(),
                            palette,
                            |this, window, cx| this.open_selected(window, cx),
                        )),
                )
                .into_any_element(),
            i18n::t("Open With"),
            palette,
            palette.window_bg,
            crate::ui::title_bar::DIALOG_CONTROLS,
        )
    }
}

fn icons_for(apps: &[OpenWithApp]) -> Vec<Option<Arc<RenderImage>>> {
    apps.iter()
        .map(|app| {
            crate::platform::current()
                .app_icon_rgba(&app.path)
                .and_then(|(width, height, rgba)| {
                    crate::image_document::render_image_from_rgba(width, height, rgba)
                })
                .map(|frame| crate::frame_bridge::gpu(&frame))
        })
        .collect()
}
