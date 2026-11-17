//! "Save Image As" options: format, JPEG quality and export scale.

use std::path::PathBuf;

use gpui_kit::{Context, FocusHandle, KeyDownEvent, Window, div, prelude::*, px, rgb};

use crate::{
    exporter::{self, ExportOptions},
    image_document::ImageDocument,
    platform,
    theme::Palette,
    ui::{
        numeric::{NumericEdit, NumericKey, clipboard_number},
        widgets,
    },
};

pub struct ExportDialog {
    document: Option<ImageDocument>,
    frame: usize,
    rotation: u16,
    format_index: usize,
    quality: i32,
    scale: i32,
    /// Folder the image will be written to, shown in the dialog.
    directory: PathBuf,
    /// Base name; the format extension is appended at export time.
    stem: String,
    focus_handle: FocusHandle,
    first_frame: bool,
    applied_language: String,
    quality_edit: NumericEdit,
    scale_edit: NumericEdit,
}

/// The export dialog's numeric fields, which accept typing.
#[derive(Clone, Copy)]
enum ExportNumber {
    Quality,
    Scale,
}

impl ExportNumber {
    fn step(self) -> f64 {
        match self {
            Self::Quality => 1.0,
            Self::Scale => 10.0,
        }
    }

    fn clamp(self, value: f64) -> f64 {
        match self {
            Self::Quality => value.round().clamp(1.0, 100.0),
            Self::Scale => value.round().clamp(10.0, 400.0),
        }
    }

    fn get(self, dialog: &ExportDialog) -> f64 {
        match self {
            Self::Quality => dialog.quality as f64,
            Self::Scale => dialog.scale as f64,
        }
    }

    fn set(self, dialog: &mut ExportDialog, value: f64) {
        let value = value.round() as i32;
        match self {
            Self::Quality => dialog.quality = value,
            Self::Scale => dialog.scale = value,
        }
    }
}

/// Suggested base name for Save As, without the extension.
fn suggested_stem(stem: &str, suffix: Option<&str>) -> String {
    match suffix {
        Some(suffix) if !suffix.is_empty() && !stem.ends_with(suffix) => {
            format!("{stem}{suffix}")
        }
        _ => stem.to_string(),
    }
}

impl ExportDialog {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            document: None,
            frame: 0,
            rotation: 0,
            format_index: 0,
            quality: exporter::DEFAULT_JPEG_QUALITY as i32,
            scale: 100,
            directory: crate::windows::save_dialog_directory(cx),
            stem: "image".to_string(),
            focus_handle: cx.focus_handle(),
            first_frame: true,
            applied_language: crate::i18n::language(),
            quality_edit: NumericEdit::new(cx),
            scale_edit: NumericEdit::new(cx),
        }
    }

    pub fn reset(
        &mut self,
        document: ImageDocument,
        source: Option<PathBuf>,
        frame: usize,
        rotation: u16,
        name_suffix: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let stem = source
            .as_ref()
            .and_then(|path| path.file_stem().and_then(|stem| stem.to_str()))
            .or_else(|| {
                std::path::Path::new(&document.name)
                    .file_stem()
                    .and_then(|stem| stem.to_str())
            })
            .unwrap_or("image");
        self.stem = suggested_stem(stem, name_suffix);
        self.directory = crate::windows::save_dialog_directory(cx);
        self.document = Some(document);
        self.frame = frame;
        self.rotation = rotation;
        self.format_index = 0;
        self.quality = exporter::DEFAULT_JPEG_QUALITY as i32;
        self.scale = 100;
        self.quality_edit.reset();
        self.scale_edit.reset();
        cx.notify();
    }

    fn format(&self) -> image::ImageFormat {
        exporter::EXPORT_FORMATS[self.format_index.min(exporter::EXPORT_FORMATS.len() - 1)]
    }

    fn suggested_name(&self, format: image::ImageFormat) -> String {
        format!("{}.{}", self.stem, exporter::format_extension(format))
    }

    fn target_path(&self, format: image::ImageFormat) -> PathBuf {
        self.directory.join(self.suggested_name(format))
    }

    /// Ask the platform picker for a full save path and adopt it as the target.
    fn choose_path(&mut self, cx: &mut Context<Self>) {
        let directory = self.directory.clone();
        let suggested = self.suggested_name(self.format());
        let extension = exporter::format_extension(self.format());
        if let Some(receiver) =
            platform::current().pick_save_path(&directory, &suggested, &[extension])
        {
            cx.spawn(async move |this, cx| {
                if let Ok(Some(path)) = receiver.await {
                    let _ = this.update(cx, |this, cx| {
                        crate::windows::remember_dialog_directory(cx, &path);
                        this.adopt_path(path);
                        cx.notify();
                    });
                }
            })
            .detach();
            return;
        }
        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = receiver.await {
                let _ = this.update(cx, |this, cx| {
                    crate::windows::remember_dialog_directory(cx, &path);
                    this.adopt_path(path);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn adopt_path(&mut self, path: PathBuf) {
        if let Some(parent) = path.parent() {
            self.directory = parent.to_path_buf();
        }
        if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
            self.stem = stem.to_string();
        }
    }

    fn number_edit(&mut self, target: ExportNumber) -> &mut NumericEdit {
        match target {
            ExportNumber::Quality => &mut self.quality_edit,
            ExportNumber::Scale => &mut self.scale_edit,
        }
    }

    fn commit_number(&mut self, target: ExportNumber) {
        if !self.number_edit(target).is_editing() {
            return;
        }
        let parsed = self.number_edit(target).parse();
        if let Some(value) = parsed {
            target.set(self, target.clamp(value));
        }
        let text = format!("{:.0}", target.get(self));
        self.number_edit(target).finish(text);
    }

    fn begin_number(&mut self, target: ExportNumber, index: Option<usize>, cx: &mut Context<Self>) {
        let text = format!("{:.0}", target.get(self));
        self.number_edit(target).begin(text, index);
        cx.notify();
    }

    fn number_key(
        &mut self,
        target: ExportNumber,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.focus_handle.clone();
        let action = self.number_edit(target).key(event);
        match action {
            NumericKey::Ignored => return,
            NumericKey::Edited => {}
            NumericKey::Commit => {
                self.commit_number(target);
                window.focus(&root, cx);
            }
            NumericKey::Cancel => {
                self.number_edit(target).cancel();
                window.focus(&root, cx);
            }
            NumericKey::StepUp => self.step_number(target, target.step(), cx),
            NumericKey::StepDown => self.step_number(target, -target.step(), cx),
            NumericKey::Paste => {
                if let Some(text) = clipboard_number(cx) {
                    self.number_edit(target).paste(&text);
                }
            }
        }
        // The dialog root closes on Escape; keep it from firing while a field
        // has the key.
        cx.stop_propagation();
        cx.notify();
    }

    fn step_number(&mut self, target: ExportNumber, delta: f64, cx: &mut Context<Self>) {
        let editing = self.number_edit(target).is_editing();
        let parsed = if editing {
            self.number_edit(target).parse()
        } else {
            None
        };
        if let Some(value) = parsed {
            target.set(self, target.clamp(value));
        }
        let next = target.clamp(target.get(self) + delta);
        target.set(self, next);
        if editing {
            self.number_edit(target).show(format!("{:.0}", next));
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn number_spin(
        &mut self,
        cx: &mut Context<Self>,
        palette: Palette,
        target: ExportNumber,
        id: &'static str,
        value_id: &'static str,
        suffix: &'static str,
        width: f32,
        enabled: bool,
    ) -> gpui_kit::AnyElement {
        let fallback = format!("{:.0}", target.get(self));
        let edit = self.number_edit(target);
        let text = edit.display(fallback);
        let caret = edit.caret();
        let select_all = edit.select_all();
        let focus = edit.focus_handle().clone();
        let step = target.step();
        widgets::editable_spin(
            cx,
            id,
            value_id,
            &text,
            caret,
            select_all,
            &focus,
            suffix,
            width,
            enabled,
            palette,
            move |this, index, _window, cx| this.begin_number(target, index, cx),
            move |this, event, window, cx| this.number_key(target, event, window, cx),
            move |this, _window, cx| this.step_number(target, -step, cx),
            move |this, _window, cx| this.step_number(target, step, cx),
        )
    }

    /// Used by the UI test harness to focus the scale field like a click does.
    #[doc(hidden)]
    pub fn preview_focus_scale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.scale_edit.focus_handle().clone();
        self.scale_edit.begin(format!("{:.0}", self.scale), None);
        window.focus(&focus, cx);
    }

    /// Used by the UI test harness to fold a pending edit into the draft.
    #[doc(hidden)]
    pub fn commit_for_test(&mut self) {
        self.commit_number(ExportNumber::Quality);
        self.commit_number(ExportNumber::Scale);
    }

    /// Used by the UI test harness to read the committed scale.
    #[doc(hidden)]
    pub fn scale_for_test(&self) -> i32 {
        self.scale
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_number(ExportNumber::Quality);
        self.commit_number(ExportNumber::Scale);
        let Some(document) = self.document.clone() else {
            return;
        };
        let format = self.format();
        let options = ExportOptions {
            format,
            quality: self.quality.clamp(1, 100) as u8,
            scale_percent: self.scale.clamp(10, 400) as u32,
        };
        let target = self.target_path(format);
        let frame = self.frame;
        let rotation = self.rotation;
        crate::windows::remember_dialog_directory(cx, &target);
        crate::ui::window::hide_window(window);
        if target.exists() {
            crate::windows::open_replace_confirmation(cx, target.clone(), move |cx| {
                crate::windows::start_export(cx, document, frame, target, options, rotation);
            });
        } else {
            crate::windows::start_export(cx, document, frame, target, options, rotation);
        }
    }
}

impl gpui_kit::Render for ExportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.first_frame {
            self.first_frame = false;
            crate::ui::window::configure_dialog_window(window);
            crate::ui::window::install_hide_on_close(window, cx);
            window.focus(&self.focus_handle, cx);
        }
        let language = crate::i18n::language();
        if self.applied_language != language {
            self.applied_language = language;
            window.set_window_title(&crate::i18n::t("Export Image"));
        }

        let palette = Palette::for_window(window);
        let format = self.format();
        let is_jpeg = format == image::ImageFormat::Jpeg;
        let mut format_row = div().flex().gap(px(6.));
        for (index, candidate) in exporter::EXPORT_FORMATS.iter().enumerate() {
            format_row = format_row.child(widgets::button(
                cx,
                format!("export-format-{index}"),
                exporter::format_label(*candidate),
                index == self.format_index,
                true,
                palette,
                move |this, _window, cx| {
                    this.format_index = index;
                    this.quality_edit.cancel();
                    cx.notify();
                },
            ));
        }

        let quality = if is_jpeg {
            self.number_spin(
                cx,
                palette,
                ExportNumber::Quality,
                "export-quality",
                "export-quality-value",
                "",
                90.,
                true,
            )
        } else {
            widgets::spin_box(
                cx,
                "export-quality",
                self.quality.to_string().into(),
                "",
                90.,
                false,
                palette,
                |_, _, _| {},
                |_, _, _| {},
            )
        };
        let scale = self.number_spin(
            cx,
            palette,
            ExportNumber::Scale,
            "export-scale",
            "export-scale-value",
            "%",
            90.,
            true,
        );

        crate::ui::title_bar::wrap(
            window,
            div()
                .id("export-window")
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(palette.window_bg))
                .text_color(rgb(palette.text))
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(|_this, event: &KeyDownEvent, window, _cx| {
                    if event.keystroke.key == "escape" {
                        crate::ui::window::hide_window(window);
                    }
                }))
                .p(px(18.))
                .gap(px(10.))
                .child(widgets::form_row(
                    "Format:",
                    format_row.into_any_element(),
                    palette,
                ))
                .child(widgets::form_row("Quality:", quality, palette))
                .child(widgets::form_row("Scale:", scale, palette))
                .child(widgets::form_row(
                    "Save to:",
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .w_full()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_1()
                                .min_w(px(0.))
                                .h(px(24.))
                                .px(px(6.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(rgb(palette.control_border))
                                .bg(rgb(palette.control_bg))
                                .text_size(px(12.))
                                .text_color(rgb(palette.text))
                                .overflow_hidden()
                                .child(self.target_path(format).display().to_string()),
                        )
                        .child(widgets::button(
                            cx,
                            "export-choose",
                            "Choose...",
                            false,
                            true,
                            palette,
                            |this, _window, cx| this.choose_path(cx),
                        ))
                        .into_any_element(),
                    palette,
                ))
                .child(div().flex_1())
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(widgets::button(
                            cx,
                            "export-cancel",
                            "Cancel",
                            false,
                            true,
                            palette,
                            |_this, window, _cx| crate::ui::window::hide_window(window),
                        ))
                        .child(widgets::button(
                            cx,
                            "export-confirm",
                            "Export",
                            true,
                            self.document.is_some(),
                            palette,
                            |this, window, cx| this.export(window, cx),
                        )),
                )
                .into_any_element(),
            crate::i18n::t("Export Image"),
            palette,
            palette.window_bg,
            crate::ui::title_bar::DIALOG_CONTROLS,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_suffix_is_applied_once() {
        assert_eq!(suggested_stem("photo", Some("-cropped")), "photo-cropped");
        assert_eq!(
            suggested_stem("photo-cropped", Some("-cropped")),
            "photo-cropped"
        );
        assert_eq!(suggested_stem("photo", None), "photo");
    }

    #[test]
    fn quality_and_scale_clamp_to_supported_ranges() {
        assert_eq!(ExportNumber::Quality.clamp(0.0), 1.0);
        assert_eq!(ExportNumber::Quality.clamp(101.0), 100.0);
        assert_eq!(ExportNumber::Quality.clamp(73.6), 74.0);
        assert_eq!(ExportNumber::Scale.clamp(5.0), 10.0);
        assert_eq!(ExportNumber::Scale.clamp(401.0), 400.0);
    }

    #[test]
    fn steppers_keep_the_original_increments() {
        assert_eq!(ExportNumber::Quality.step(), 1.0);
        assert_eq!(ExportNumber::Scale.step(), 10.0);
    }
}
