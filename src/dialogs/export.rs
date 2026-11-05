//! "Save Image As" options: format, JPEG quality and export scale.

use std::path::PathBuf;

use gpui_kit::{
    Context, FocusHandle, KeyDownEvent, SharedString, Window, div, prelude::*, px, rgb,
};

use crate::{
    exporter::{self, ExportOptions},
    image_document::ImageDocument,
    platform,
    theme::Palette,
    ui::widgets,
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
        }
    }

    pub fn reset(
        &mut self,
        document: ImageDocument,
        source: Option<PathBuf>,
        frame: usize,
        rotation: u16,
        cx: &mut Context<Self>,
    ) {
        self.stem = source
            .as_ref()
            .and_then(|path| path.file_stem().and_then(|stem| stem.to_str()))
            .or_else(|| {
                std::path::Path::new(&document.name)
                    .file_stem()
                    .and_then(|stem| stem.to_str())
            })
            .unwrap_or("image")
            .to_string();
        self.directory = crate::windows::save_dialog_directory(cx);
        self.document = Some(document);
        self.frame = frame;
        self.rotation = rotation;
        self.format_index = 0;
        self.quality = exporter::DEFAULT_JPEG_QUALITY as i32;
        self.scale = 100;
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

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                    cx.notify();
                },
            ));
        }

        let quality_value: SharedString = self.quality.to_string().into();
        let quality = widgets::spin_box(
            cx,
            "export-quality",
            quality_value,
            "",
            90.,
            is_jpeg,
            palette,
            |this, _window, cx| {
                this.quality = (this.quality - 1).max(1);
                cx.notify();
            },
            |this, _window, cx| {
                this.quality = (this.quality + 1).min(100);
                cx.notify();
            },
        );
        let scale_value: SharedString = self.scale.to_string().into();
        let scale = widgets::spin_box(
            cx,
            "export-scale",
            scale_value,
            "%",
            90.,
            true,
            palette,
            |this, _window, cx| {
                this.scale = (this.scale - 10).max(10);
                cx.notify();
            },
            |this, _window, cx| {
                this.scale = (this.scale + 10).min(400);
                cx.notify();
            },
        );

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
    }
}
