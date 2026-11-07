//! Download progress window for Open URL (qView uses QProgressDialog).
//!
//! The dialog owns an `AtomicBool` that the download loop polls, so pressing
//! Cancel — or closing the window — aborts the transfer without waiting for the
//! response to finish.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use gpui_kit::{
    Context, FocusHandle, KeyDownEvent, SharedString, Window, div, prelude::*, px, rgb,
};

use crate::{
    dialogs::info::format_bytes,
    theme::Palette,
    ui::{widgets, window as window_util},
};

/// Fixed bar width; the dialog window is not resizable.
const BAR_WIDTH: f32 = 380.0;

pub struct ProgressDialog {
    title: SharedString,
    detail: SharedString,
    /// 0..=1 when the server sent a Content-Length.
    progress: Option<f32>,
    cancelled: Arc<AtomicBool>,
    /// Which transfer this window currently belongs to. Late updates from a
    /// superseded download are ignored.
    generation: u64,
    /// Set when the transfer ended, so a queued "show" cannot resurrect the
    /// window after a very fast download.
    finished: bool,
    focus_handle: FocusHandle,
    first_frame: bool,
    applied_language: String,
}

impl ProgressDialog {
    pub fn new(
        title: &str,
        cancelled: Arc<AtomicBool>,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            title: crate::i18n::t(title),
            detail: SharedString::default(),
            progress: None,
            cancelled,
            generation,
            finished: false,
            focus_handle: cx.focus_handle(),
            first_frame: true,
            applied_language: crate::i18n::language(),
        }
    }

    /// Reuse the window for a new transfer.
    pub fn reset(&mut self, cancelled: Arc<AtomicBool>, generation: u64, title: &str) {
        self.cancelled = cancelled;
        self.generation = generation;
        self.finished = false;
        self.title = crate::i18n::t(title);
        self.detail = SharedString::default();
        self.progress = None;
    }

    /// Whether this window still belongs to the given transfer.
    pub fn owns(&self, generation: u64) -> bool {
        self.generation == generation
    }

    /// Mark the transfer as over. A pending deferred show checks this.
    pub fn finish(&mut self) {
        self.finished = true;
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn set_progress(
        &mut self,
        generation: u64,
        received: u64,
        total: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self.generation != generation {
            return;
        }
        self.progress = total
            .filter(|total| *total > 0)
            .map(|total| (received as f32 / total as f32).clamp(0.0, 1.0));
        self.detail = match total.filter(|total| *total > 0) {
            Some(total) => format!("{} / {}", format_bytes(received), format_bytes(total)).into(),
            None => format_bytes(received).into(),
        };
        cx.notify();
    }

    fn cancel(&mut self, window: &mut Window) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.finished = true;
        window_util::hide_window(window);
    }
}

impl gpui_kit::Render for ProgressDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = crate::i18n::language();
        if self.applied_language != language {
            self.applied_language = language;
            window.set_window_title(&crate::i18n::t("Open URL..."));
        }
        if self.first_frame {
            self.first_frame = false;
            window_util::configure_dialog_window(window);
            // Closing the window must abort the transfer as well.
            #[cfg(target_os = "macos")]
            {
                let cancelled = self.cancelled.clone();
                window.on_window_should_close(cx, move |window, _cx| {
                    cancelled.store(true, Ordering::SeqCst);
                    window_util::hide_window(window);
                    false
                });
            }
            window.focus(&self.focus_handle, cx);
        }
        let palette = Palette::for_window(window);
        // Without a Content-Length the bar becomes a dimmed, full-width track so
        // the window still reads as "working" while the byte count ticks up.
        let (fill_width, fill_opacity) = match self.progress {
            Some(fraction) => (BAR_WIDTH * fraction, 1.0),
            None => (BAR_WIDTH, 0.35),
        };

        let cancelled = self.cancelled.clone();
        crate::ui::title_bar::wrap_with_close(
            window,
            div()
                .id("progress-window")
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(palette.window_bg))
                .text_color(rgb(palette.text))
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, _cx| {
                    if event.keystroke.key == "escape" {
                        this.cancel(window);
                    }
                }))
                .p(px(20.))
                .gap(px(12.))
                .child(div().text_size(px(13.)).child(self.title.clone()))
                .child(
                    div()
                        .h(px(8.))
                        .w(px(BAR_WIDTH))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(rgb(palette.control_border))
                        .bg(rgb(palette.control_bg))
                        .child(
                            div()
                                .h_full()
                                .w(px(fill_width))
                                .rounded(px(4.))
                                .bg(rgb(palette.accent))
                                .opacity(fill_opacity),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(palette.secondary_text))
                        .child(self.detail.clone()),
                )
                .child(div().flex_1())
                .child(div().flex().justify_end().child(widgets::button(
                    cx,
                    "progress-cancel",
                    "Cancel",
                    false,
                    true,
                    palette,
                    |this, window, _cx| this.cancel(window),
                )))
                .into_any_element(),
            crate::i18n::t("Open URL..."),
            palette,
            palette.window_bg,
            crate::ui::title_bar::DIALOG_CONTROLS,
            move |window, _cx| {
                // Closing the window must abort the transfer as well.
                cancelled.store(true, Ordering::SeqCst);
                crate::ui::window::hide_window(window);
            },
        )
    }
}
