//! "Save Image As" options: format, JPEG quality, export scale and EXIF.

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
    /// Replay for the source-space re-decode (orientation + crop).
    source_replay: crate::windows::SourceReplay,
    format_index: usize,
    quality: i32,
    scale: i32,
    /// Whether the source EXIF travels with the exported file. Shown as a
    /// checkbox only when the document has EXIF; defaults to on each open.
    keep_exif: bool,
    /// When EXIF is kept, rebuild it for sharing: drop GPS, device/lens
    /// identity, serial numbers, dates, comments and maker notes while keeping
    /// technical capture settings. Shown only while `keep_exif` is checked;
    /// defaults to off each open.
    sanitize_exif: bool,
    /// Folder the image will be written to, shown in the dialog.
    directory: PathBuf,
    /// Base name; the format extension is appended at export time.
    stem: String,
    /// File the image came from; a brand-new target inherits its metadata.
    source: Option<PathBuf>,
    /// Runs after the file is written; the crop window uses it to adopt the
    /// cropped document only once the save succeeded.
    after_export: Option<crate::windows::ExportCompletion>,
    /// A background read-only check is in flight; ignore extra Export clicks.
    preparing: bool,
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

/// Start Save As on the source format so saving a cropped JPEG does not turn
/// the copy into a PNG unless the user asks for it. Sources without an offered
/// format (including WebP) fall back to PNG.
fn preferred_format_index(source: Option<&PathBuf>) -> usize {
    let extension = source
        .and_then(|path| path.extension())
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase());
    let format = match extension.as_deref() {
        Some("jpg" | "jpeg") => image::ImageFormat::Jpeg,
        Some("png") => image::ImageFormat::Png,
        _ => return 0,
    };
    exporter::EXPORT_FORMATS
        .iter()
        .position(|candidate| *candidate == format)
        .unwrap_or(0)
}

/// JPEG quality last chosen in this or a previous run.
fn remembered_quality(cx: &gpui_kit::App) -> i32 {
    crate::app_state::state(cx)
        .prefs
        .export_jpeg_quality
        .clamp(1, 100) as i32
}

impl ExportDialog {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            document: None,
            frame: 0,
            source_replay: crate::windows::SourceReplay::default(),
            format_index: 0,
            quality: remembered_quality(cx),
            scale: 100,
            keep_exif: true,
            sanitize_exif: false,
            directory: crate::windows::save_dialog_directory(cx),
            stem: "image".to_string(),
            source: None,
            after_export: None,
            preparing: false,
            focus_handle: cx.focus_handle(),
            first_frame: true,
            applied_language: crate::i18n::language(),
            quality_edit: NumericEdit::new(cx),
            scale_edit: NumericEdit::new(cx),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn reset(
        &mut self,
        document: ImageDocument,
        source: Option<PathBuf>,
        frame: usize,
        source_replay: crate::windows::SourceReplay,
        name_suffix: Option<&str>,
        after_export: Option<crate::windows::ExportCompletion>,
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
        self.source = source.clone();
        self.directory = crate::windows::save_dialog_directory(cx);
        self.document = Some(document);
        self.frame = frame;
        self.source_replay = source_replay;
        self.after_export = after_export;
        self.preparing = false;
        self.format_index = preferred_format_index(source.as_ref());
        self.quality = remembered_quality(cx);
        self.scale = 100;
        self.keep_exif = true;
        self.sanitize_exif = false;
        self.quality_edit.reset();
        self.scale_edit.reset();
        cx.notify();
    }

    fn format(&self) -> image::ImageFormat {
        exporter::EXPORT_FORMATS[self.format_index.min(exporter::EXPORT_FORMATS.len() - 1)]
    }

    /// Whether a caller (the crop window) is waiting for a successful save.
    pub fn has_pending_completion(&self) -> bool {
        self.after_export.is_some()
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

    /// Used by the UI test harness to run the same path as the Export button.
    #[doc(hidden)]
    pub fn export_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.export(window, cx);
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

    /// Used by the UI test harness to read the EXIF checkbox state.
    #[doc(hidden)]
    pub fn keep_exif_for_test(&self) -> bool {
        self.keep_exif
    }

    /// Used by the UI test harness to toggle the EXIF checkbox like a click.
    #[doc(hidden)]
    pub fn set_keep_exif_for_test(&mut self, keep: bool, cx: &mut Context<Self>) {
        self.keep_exif = keep;
        cx.notify();
    }

    /// Used by the UI test harness to read the sharing sanitization state.
    #[doc(hidden)]
    pub fn sanitize_exif_for_test(&self) -> bool {
        self.sanitize_exif
    }

    /// Used by the UI test harness to toggle the sharing sanitization box.
    #[doc(hidden)]
    pub fn set_sanitize_exif_for_test(&mut self, sanitize: bool, cx: &mut Context<Self>) {
        self.sanitize_exif = sanitize;
        cx.notify();
    }

    /// Used by the UI test harness to read the committed scale.
    #[doc(hidden)]
    pub fn scale_for_test(&self) -> i32 {
        self.scale
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // While the read-only probe is in flight, closing would hide the dialog
        // but leave the export running; keep it open like Escape does.
        if self.preparing {
            return;
        }
        crate::windows::mark_dialog_blocker(cx, window.window_handle().window_id(), false);
        crate::ui::window::hide_window(window);
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preparing {
            return;
        }
        self.commit_number(ExportNumber::Quality);
        self.commit_number(ExportNumber::Scale);
        let Some(document) = self.document.clone() else {
            return;
        };
        let quality = self.quality.clamp(1, 100) as u8;
        let state = crate::app_state::state_mut(cx);
        if state.prefs.export_jpeg_quality != quality {
            state.prefs.export_jpeg_quality = quality;
            state.save();
        }
        let format = self.format();
        let exif = self.keep_exif.then(|| document.meta.exif.clone()).flatten();
        let options = ExportOptions {
            format,
            quality,
            scale_percent: self.scale.clamp(10, 400) as u32,
            // Fallback tag for working-space pixels; `start_export` replaces
            // this when it can keep the source file's own colour space.
            icc: crate::image_document::working_space_icc(),
            // Chosen by the dialog's EXIF checkboxes (only shown when the
            // document has EXIF; preserving whole EXIF is on by default and
            // sharing sanitization is opt-in).
            exif,
            sanitize_exif: self.keep_exif && self.sanitize_exif,
        };
        let target = self.target_path(format);
        let frame = self.frame;
        let source_replay = self.source_replay;
        let source = self.source.clone();
        let after_export = self.after_export.take();
        crate::windows::remember_dialog_directory(cx, &target);
        let handle = window.window_handle();
        self.preparing = true;
        cx.notify();
        let check_path = target.clone();
        let probe = cx.background_executor().spawn(async move {
            let read_only = std::fs::metadata(&check_path)
                .ok()
                .is_some_and(|metadata| metadata.permissions().readonly());
            (read_only, check_path.exists())
        });
        cx.spawn(async move |this, cx| {
            let (read_only, target_exists) = probe.await;
            let _ = this.update(cx, |this, cx| {
                this.preparing = false;
                cx.notify();
                if read_only {
                    crate::windows::open_alert(
                        cx,
                        crate::i18n::t("The file is read-only.").to_string(),
                    );
                    return;
                }
                crate::windows::mark_dialog_blocker(cx, handle.window_id(), false);
                let _ = handle.update(cx, |_, window, _| crate::ui::window::hide_window(window));
                if target_exists {
                    crate::windows::open_replace_confirmation(cx, target.clone(), move |cx| {
                        crate::windows::start_export(
                            cx,
                            document,
                            frame,
                            target,
                            options,
                            source_replay,
                            source,
                            after_export,
                        );
                    });
                } else {
                    crate::windows::start_export(
                        cx,
                        document,
                        frame,
                        target,
                        options,
                        source_replay,
                        source,
                        after_export,
                    );
                }
            });
        })
        .detach();
    }
}

impl gpui_kit::Render for ExportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.first_frame {
            self.first_frame = false;
            crate::ui::window::install_dialog_close(window, cx, |this, window, cx| {
                this.close(window, cx);
            });
            window.focus(&self.focus_handle, cx);
        }
        crate::ui::window::sync_dialog_title(window, &mut self.applied_language, "Export Image");

        let palette = Palette::for_window(window);
        let weak = cx.entity().downgrade();
        let format = self.format();
        let is_jpeg = format == image::ImageFormat::Jpeg;
        let mut format_row = div().flex().gap(px(6.));
        for (index, candidate) in exporter::EXPORT_FORMATS.iter().enumerate() {
            format_row = format_row.child(widgets::button(
                cx,
                format!("export-format-{index}"),
                exporter::format_label(*candidate),
                index == self.format_index,
                !self.preparing,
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
                !self.preparing,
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
            !self.preparing,
        );
        // Only offer the choices when there is metadata to keep; preserving
        // EXIF defaults to on and resets whenever the dialog opens. The
        // sharing sanitization row only applies while EXIF is being kept.
        let has_exif = self
            .document
            .as_ref()
            .is_some_and(|document| document.meta.exif.is_some());
        let exif_option = has_exif.then(|| {
            widgets::form_row_control(widgets::checkbox(
                cx,
                "export-keep-exif",
                "Preserve EXIF metadata",
                self.keep_exif,
                !self.preparing,
                palette,
                |this, _window, cx| {
                    this.keep_exif = !this.keep_exif;
                    cx.notify();
                },
            ))
        });
        let sanitize_option = (has_exif && self.keep_exif).then(|| {
            widgets::form_row_control(widgets::checkbox(
                cx,
                "export-sanitize-exif",
                "Remove personal info (GPS, device, date)",
                self.sanitize_exif,
                !self.preparing,
                palette,
                |this, _window, cx| {
                    this.sanitize_exif = !this.sanitize_exif;
                    cx.notify();
                },
            ))
        });

        crate::ui::title_bar::wrap_with_close(
            window,
            div()
                .id("export-window")
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(palette.window_bg))
                .text_color(rgb(palette.text))
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" && !this.preparing {
                        this.close(window, cx);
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
                .when_some(exif_option, |this, row| this.child(row))
                .when_some(sanitize_option, |this, row| this.child(row))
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
                            !self.preparing,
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
                            !self.preparing,
                            palette,
                            |this, window, cx| this.close(window, cx),
                        ))
                        .child(widgets::button(
                            cx,
                            "export-confirm",
                            "Export",
                            true,
                            self.document.is_some() && !self.preparing,
                            palette,
                            |this, window, cx| this.export(window, cx),
                        )),
                )
                .into_any_element(),
            crate::i18n::t("Export Image"),
            palette,
            palette.window_bg,
            crate::ui::title_bar::DIALOG_CONTROLS,
            move |window, cx| {
                if let Some(this) = weak.upgrade() {
                    this.update(cx, |this, cx| this.close(window, cx));
                }
            },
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
    fn save_as_starts_on_the_source_format() {
        assert_eq!(preferred_format_index(Some(&PathBuf::from("photo.jpg"))), 1);
        assert_eq!(
            preferred_format_index(Some(&PathBuf::from("photo.JPEG"))),
            1
        );
        assert_eq!(
            preferred_format_index(Some(&PathBuf::from("photo.webp"))),
            0
        );
        assert_eq!(preferred_format_index(Some(&PathBuf::from("photo.png"))), 0);
        assert_eq!(preferred_format_index(Some(&PathBuf::from("photo.gif"))), 0);
        assert_eq!(preferred_format_index(None), 0);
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
