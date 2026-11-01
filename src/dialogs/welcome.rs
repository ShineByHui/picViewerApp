//! qView's first-launch welcome window.

use gpui_kit::{Context, FocusHandle, KeyDownEvent, Window, div, prelude::*, px, rgb};

use crate::{
    app_state::{self, AppState},
    i18n,
    theme::{LATO, Palette},
    ui::widgets,
};

pub struct WelcomeDialog {
    focus_handle: FocusHandle,
    first_frame: bool,
    applied_language: String,
}

impl WelcomeDialog {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            first_frame: true,
            applied_language: crate::i18n::language(),
        }
    }
}

impl gpui_kit::Render for WelcomeDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = crate::i18n::language();
        if self.applied_language != language {
            self.applied_language = language;
            window.set_window_title(&crate::i18n::t("Welcome"));
        }
        if self.first_frame {
            self.first_frame = false;
            crate::ui::window::install_hide_on_close(window, cx);
            crate::ui::window::configure_dialog_window(window);
            window.focus(&self.focus_handle, cx);
        }
        let palette = Palette::dark_for_window(window);
        let update_notifications = app_state::state(cx).settings().update_notifications;

        let bullets = [
            "Right click to access the main menu",
            "Drag the image to reposition it",
            "Scroll to zoom in and out",
            "Use arrow keys to switch files",
        ];

        let mut list = div().flex().flex_col().gap(px(5.));
        for bullet in bullets {
            list = list.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(9.))
                    .font_family(LATO)
                    .text_size(px(14.))
                    .text_color(rgb(0xFFFFFF))
                    .child("•")
                    .child(i18n::t(bullet)),
            );
        }

        let update_checkbox = widgets::checkbox(
            cx,
            "welcome-update-checkbox",
            "Enable update notifications on startup",
            update_notifications,
            true,
            palette,
            |_this, _window, cx| {
                {
                    let state = cx.global_mut::<AppState>();
                    state.prefs.options.update_notifications =
                        !state.prefs.options.update_notifications;
                    state.save();
                }
                cx.notify();
            },
        );

        div()
            .id("welcome-window")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x212121))
            .text_color(rgb(0xFFFFFF))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|_this, event: &KeyDownEvent, window, _cx| {
                if event.keystroke.key == "escape" {
                    crate::ui::window::hide_window(window);
                }
            }))
            .px(px(30.))
            .pt(px(22.))
            .pb(px(24.))
            .child(
                div()
                    .font_family(LATO)
                    .font_weight(gpui_kit::FontWeight::LIGHT)
                    .text_size(px(70.))
                    .text_color(rgb(0xFFFFFF))
                    .child(i18n::t("Welcome")),
            )
            .child(div().h(px(10.)))
            .child(
                div()
                    .font_family(LATO)
                    .text_size(px(17.))
                    .line_height(px(23.))
                    .text_color(rgb(0xFFFFFF))
                    .child(i18n::t("Thank you for downloading picViewerApp."))
                    .child(div().child(i18n::t("Here's a few tips to get you started:"))),
            )
            .child(div().h(px(18.)))
            .child(list)
            .child(div().flex_1())
            .child(update_checkbox)
    }
}
