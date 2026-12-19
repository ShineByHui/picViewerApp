//! Transient toast messages for the main window.

use super::MainWindow;
use gpui_kit::{Context, SharedString};
use std::time::Duration;

/// How long a toast stays on screen before dismissing itself.
const TOAST_DURATION: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct ToastState {
    message: Option<SharedString>,
    /// Monotonic id so an older timer cannot clear a newer toast.
    generation: u64,
}

impl MainWindow {
    /// Show `message` near the bottom of the viewer for a few seconds.
    pub(super) fn show_toast(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        let message = message.into();
        self.toast.generation = self.toast.generation.wrapping_add(1);
        let generation = self.toast.generation;
        self.toast.message = Some(message);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_DURATION).await;
            let _ = this.update(cx, |this, cx| {
                if this.toast.generation == generation {
                    this.toast.message = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn toast_message(&self) -> Option<&SharedString> {
        self.toast.message.as_ref()
    }

    /// Tell the user why a menu action did nothing.
    pub(super) fn show_unavailable_toast(&mut self, cx: &mut Context<Self>) {
        self.show_toast(crate::i18n::t("This option is unavailable."), cx);
    }
}
