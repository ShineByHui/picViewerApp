//! Culling review rendering: the status overlay, action bar, decision lists
//! dock, summary modal and copy-progress modal.

use std::sync::atomic::Ordering;

use gpui_kit::{
    AnyElement, AppContext, Context, FontWeight, MouseButton, MouseDownEvent, ObjectFit, Pixels,
    ScrollEvent, SharedString, Size, Window, div, img, px, rgb, rgba,
};

use super::super::sidebar::mix;
use super::CULLING_DOCK_WIDTH;
use super::state::*;
use crate::culling::{CullCounts, CullDecision};
use crate::i18n::{t, tf};
use crate::main_window::{
    InteractiveElement, IntoElement, MainWindow, ParentElement, RenderSettings,
    StatefulInteractiveElement, Styled, StyledImage, color_mode, perceived_brightness,
};
use crate::theme::lucide;
use crate::theme::overlay::{ACCENT, BAR_BG, SEPARATOR};
use crate::thumbnail_cache::ThumbKey;

const KEEP_COLOR: u32 = 0x34C759;
const REJECT_COLOR: u32 = 0xFF453A;
const KEEP_TEXT: u32 = 0x7EE787;
const REJECT_TEXT: u32 = 0xFF8A80;
const PANEL_BG: u32 = 0x1C1C1EF7;
const PANEL_BORDER: u32 = 0xFFFFFF26;

#[derive(Clone, Copy)]
enum ButtonTone {
    Neutral,
    Keep,
    Reject,
}

fn button_colors(tone: ButtonTone, enabled: bool) -> (u32, u32, u32, u32) {
    if !enabled {
        return (0xFFFFFF12, 0xFFFFFF12, 0x8A8A8F, 0xFFFFFF1A);
    }
    match tone {
        ButtonTone::Neutral => (0xFFFFFF1A, 0xFFFFFF2E, 0xFFFFFF, 0xFFFFFF33),
        ButtonTone::Keep => (0x2E9E5B, 0x37B36A, 0xFFFFFF, 0x37B36A),
        ButtonTone::Reject => (0xB93A3E, 0xCF4348, 0xFFFFFF, 0xD14B50),
    }
}

fn overlay_button(
    cx: &mut Context<MainWindow>,
    id: &'static str,
    label: impl Into<SharedString>,
    tone: ButtonTone,
    enabled: bool,
    fill: bool,
    on_press: impl Fn(&mut MainWindow, &mut Context<MainWindow>) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    let (background, hover, text, border) = button_colors(tone, enabled);
    let mut button = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(32.))
        .px(px(14.))
        .rounded(px(10.))
        .border_1()
        .border_color(rgba(border))
        .bg(rgba(background))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(text))
        .child(label);
    if fill {
        button = button.w_full();
    }
    if enabled {
        button = button
            .cursor_pointer()
            .hover(move |style| style.bg(rgba(hover)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    on_press(this, cx);
                }),
            );
    } else {
        button = button.opacity(0.55);
    }
    button.into_any_element()
}

/// Round icon button for stepping to the previous/next image in the culling
/// bar, replacing the plain `←/→` text hint.
fn nav_button(
    cx: &mut Context<MainWindow>,
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    delta: isize,
) -> AnyElement {
    let tip: SharedString = t(label);
    let tooltip_label = tip.clone();
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(tip)
        .tooltip(move |_, cx| {
            cx.new(|_| crate::ui::title_bar::ControlTooltip {
                text: tooltip_label.clone(),
            })
            .into()
        })
        .flex()
        .items_center()
        .justify_center()
        .size(px(32.))
        .rounded_full()
        .bg(rgba(0xFFFFFF14))
        .hover(|style| style.bg(rgba(0xFFFFFF2B)))
        .cursor_pointer()
        .child(
            gpui_kit::svg()
                .data(icon.as_bytes())
                .size(px(18.))
                .text_color(rgb(0xFFFFFF)),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.cull_step_in_list(delta, cx);
            }),
        )
        .into_any_element()
}

fn hint(text: impl Into<SharedString>) -> AnyElement {
    let text: SharedString = text.into();
    div()
        .px(px(4.))
        .text_size(px(11.))
        .text_color(rgb(0xFFFFFF99))
        .child(text)
        .into_any_element()
}

fn modal_backdrop(panel: AnyElement, cx: &mut Context<MainWindow>) -> AnyElement {
    div()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .right(px(0.))
        .bottom(px(0.))
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x00000099))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
            }),
        )
        .on_scroll(cx.listener(|_, _: &ScrollEvent, _, cx| {
            cx.stop_propagation();
        }))
        .child(panel)
        .into_any_element()
}

impl MainWindow {
    pub(in crate::main_window) fn render_culling(
        &self,
        settings: &RenderSettings,
        palette: crate::theme::Palette,
        viewport_size: Size<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.culling.active {
            return None;
        }
        if let Some(batch) = self.culling.batch.as_ref() {
            return Some(self.render_culling_progress(batch, cx));
        }
        // Use the snapshot kept in sync with the folder by `sync_culling`
        // instead of re-cloning the folder listing every render.
        let entries = self.culling.entries.as_slice();
        if entries.is_empty() {
            return None;
        }
        let counts = self.culling.session.counts_for(entries);
        if self.culling.summary_open {
            return Some(self.render_culling_summary(counts, viewport_size, cx));
        }

        let current_path = self.culling_current_path();
        let decision = current_path
            .as_deref()
            .map(|path| self.culling.session.decision(path))
            .unwrap_or_default();
        let current_index = self
            .session
            .folder
            .as_ref()
            .map(|folder| folder.index() + 1)
            .unwrap_or(1);
        let total = entries.len().max(1);

        let status = div()
            .absolute()
            .top(px(10.))
            .left(px(0.))
            .right(px(0.))
            .flex()
            .justify_center()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(rgba(0x000000CC))
                    .text_size(px(12.))
                    .text_color(rgb(0xFFFFFF))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                        "{}  {}/{}",
                        t("Culling"),
                        current_index,
                        total
                    )))
                    .child(div().w(px(1.)).h(px(12.)).bg(rgba(0xFFFFFF33)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(div().text_color(rgb(KEEP_TEXT)).child(t("Keep")))
                            .child(counts.keep.to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(div().text_color(rgb(REJECT_TEXT)).child(t("Reject")))
                            .child(counts.reject.to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(div().text_color(rgb(0xFFFFFFB3)).child(t("Pending")))
                            .child(counts.pending.to_string()),
                    ),
            );

        let mut image_overlay = div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .right(px(CULLING_DOCK_WIDTH))
            .bottom(px(0.))
            .child(status);

        let badge = match decision {
            CullDecision::Keep => Some((t("Keep"), KEEP_COLOR)),
            CullDecision::Reject => Some((t("Reject"), REJECT_COLOR)),
            CullDecision::Pending => None,
        };
        if let Some((label, color)) = badge {
            image_overlay = image_overlay.child(
                div()
                    .absolute()
                    .top(px(12.))
                    .right(px(14.))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .bg(rgba((color << 8) | 0xF0))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xFFFFFF))
                    .child(label),
            );
        }

        let bar = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(16.))
            .bg(rgba(BAR_BG))
            .border_1()
            .border_color(rgba(0xFFFFFF1A))
            .shadow_lg()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                }),
            )
            .child(nav_button(
                cx,
                "cull-prev",
                lucide::CHEVRON_LEFT,
                "Previous File",
                -1,
            ))
            .child(nav_button(
                cx,
                "cull-next",
                lucide::CHEVRON_RIGHT,
                "Next File",
                1,
            ))
            .child(div().w(px(1.)).h(px(16.)).bg(rgba(SEPARATOR)))
            .child(overlay_button(
                cx,
                "cull-keep",
                format!("{}  K", t("Keep")),
                ButtonTone::Keep,
                true,
                false,
                |this, cx| this.cull_mark_current(CullDecision::Keep, cx),
            ))
            .child(overlay_button(
                cx,
                "cull-reject",
                format!("{}  X", t("Reject")),
                ButtonTone::Reject,
                true,
                false,
                |this, cx| this.cull_mark_current(CullDecision::Reject, cx),
            ))
            .child(overlay_button(
                cx,
                "cull-clear",
                format!("{}  U", t("Clear Mark")),
                ButtonTone::Neutral,
                true,
                false,
                |this, cx| this.cull_clear_current(cx),
            ))
            .child(overlay_button(
                cx,
                "cull-undo",
                format!("{}  Z", t("Undo")),
                ButtonTone::Neutral,
                true,
                false,
                |this, cx| this.cull_undo(cx),
            ))
            .child(div().w(px(1.)).h(px(16.)).bg(rgba(SEPARATOR)))
            .child(hint(format!("Esc {}", t("Exit"))));

        let bottom = div()
            .absolute()
            .bottom(px(14.))
            .left(px(0.))
            .right(px(0.))
            .flex()
            .justify_center()
            .child(bar);
        image_overlay = image_overlay.child(bottom);

        let dock = self.render_culling_dock(settings, palette, window, cx);

        Some(
            div()
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .right(px(0.))
                .bottom(px(0.))
                .child(image_overlay)
                .child(dock)
                .into_any_element(),
        )
    }

    /// Right-hand dock with the three decision lists (pending / keep /
    /// reject), each virtualised with small cover thumbnails.
    fn render_culling_dock(
        &self,
        settings: &RenderSettings,
        palette: crate::theme::Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bright = perceived_brightness(settings.background) > 0.5;
        let panel_bg = if bright {
            mix(settings.background, 0x000000, 0.08)
        } else {
            mix(settings.background, 0xFFFFFF, 0.04)
        };
        let text = if bright { 0x000000 } else { 0xFFFFFF };
        let secondary = if bright { 0x00000099 } else { 0xFFFFFF99 };
        let separator = if bright { 0x0000001F } else { 0xFFFFFF1F };
        let placeholder = if bright { 0x00000014 } else { 0xFFFFFF1F };
        let hover_bg = if bright { 0x0000000F } else { 0xFFFFFF0F };
        let accent = palette.accent;
        let keep_label = if bright { 0x1F7A3D } else { KEEP_TEXT };
        let reject_label = if bright { 0xC62828 } else { REJECT_TEXT };
        let current_path = self.culling_current_path();
        let mode = self.culling.key_mode.unwrap_or_else(|| color_mode(cx));
        let device = if self.culling.key_device == 0 {
            (LIST_TILE * window.scale_factor()).round().max(1.0) as u32
        } else {
            self.culling.key_device
        };
        let thumbs = self.culling.thumbs.clone();
        let owner = self.culling.owner;
        let weak = cx.entity().downgrade();
        let mut sections: Vec<AnyElement> = Vec::with_capacity(3);
        for (idx, list) in self.culling.lists.iter().enumerate() {
            let (label, label_color, dot_color) = match idx {
                LIST_PENDING => (t("Pending"), secondary, secondary),
                LIST_KEEP => (t("Keep"), keep_label, KEEP_COLOR),
                _ => (t("Reject"), reject_label, REJECT_COLOR),
            };
            let paths = list.paths.clone();
            let count = paths.len();
            let handle = list.scroll.clone();
            let mut header = div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .h(px(34.))
                .px(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(div().size(px(7.)).rounded_full().bg(rgb(dot_color)))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(label_color))
                                .child(label),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(px(16.))
                                .min_w(px(18.))
                                .px(px(5.))
                                .rounded_full()
                                .bg(rgba((label_color << 8) | 0x24))
                                .text_size(px(10.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(label_color))
                                .child(count.to_string()),
                        ),
                );
            if idx == LIST_KEEP && count > 0 {
                let weak_save = weak.clone();
                header = header.child(
                    div()
                        .id("culling-save")
                        .flex()
                        .items_center()
                        .h(px(22.))
                        .px(px(9.))
                        .rounded_full()
                        .bg(rgba((keep_label << 8) | 0x1F))
                        .text_size(px(10.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(keep_label))
                        .cursor_pointer()
                        .hover(move |style| style.bg(rgba((keep_label << 8) | 0x3D)))
                        .child(t("Save"))
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_: &MouseDownEvent, _window, cx| {
                                cx.stop_propagation();
                                if let Some(entity) = weak_save.upgrade() {
                                    entity.update(cx, |this, cx| {
                                        this.start_culling_copy(cx);
                                    });
                                }
                            },
                        ),
                );
            }
            let mut section = div().flex().flex_col().flex_1().min_h(px(0.));
            if idx > 0 {
                section = section.border_t_1().border_color(rgba(separator));
            }
            section = section.child(header);
            if count == 0 {
                section = section.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h(px(0.))
                        .items_center()
                        .justify_center()
                        .text_size(px(11.))
                        .text_color(rgb(secondary))
                        .child("—"),
                );
            } else {
                let paths_for_list = paths.clone();
                let current_for_list = current_path.clone();
                let thumbs_for_list = thumbs.clone();
                let weak_for_list = weak.clone();
                let list = gpui_kit::uniform_list(
                    ("culling-list", idx as u64),
                    count,
                    move |range, _window, _cx| {
                        range
                            .map(|row| {
                                let path = paths_for_list[row].clone();
                                let is_current =
                                    current_for_list.as_deref() == Some(path.as_path());
                                let name = path
                                    .file_name()
                                    .map(|name| name.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                let key = ThumbKey::new(&path, mode, device, device);
                                let thumb = thumbs_for_list.get(owner, &key);
                                let weak_row = weak_for_list.clone();
                                let click_path = path.clone();
                                let mut card = div()
                                    .id(("culling-row", ((idx as u64) << 32) | row as u64))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .w_full()
                                    .h(px(LIST_CARD_HEIGHT))
                                    .px(px(5.))
                                    .rounded(px(10.))
                                    .cursor_pointer()
                                    .hover(move |style| style.bg(rgba(hover_bg)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        move |_: &MouseDownEvent, _window, cx| {
                                            cx.stop_propagation();
                                            if let Some(entity) = weak_row.upgrade() {
                                                entity.update(cx, |this, cx| {
                                                    this.open_culling_path(click_path.clone(), cx);
                                                });
                                            }
                                        },
                                    );
                                if is_current {
                                    card = card.bg(rgba((accent << 8) | 0x26)).child(
                                        div()
                                            .absolute()
                                            .left(px(0.))
                                            .top(px(9.))
                                            .bottom(px(9.))
                                            .w(px(3.))
                                            .rounded_full()
                                            .bg(rgb(accent)),
                                    );
                                }
                                let thumb_el: AnyElement = if let Some(image) = thumb {
                                    img(image)
                                        .flex_none()
                                        .size(px(LIST_TILE))
                                        .rounded(px(7.))
                                        .border_1()
                                        .border_color(rgba(separator))
                                        .object_fit(ObjectFit::Cover)
                                        .into_any_element()
                                } else {
                                    div()
                                        .flex_none()
                                        .size(px(LIST_TILE))
                                        .rounded(px(7.))
                                        .bg(rgba(placeholder))
                                        .into_any_element()
                                };
                                let tip_name = name.clone();
                                let name_el = div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .text_size(px(12.))
                                    .font_weight(if is_current {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(rgb(text))
                                    .child(name);
                                div()
                                    .w_full()
                                    .h(px(LIST_ROW_HEIGHT))
                                    .px(px(6.))
                                    .flex()
                                    .items_center()
                                    .child(
                                        card.tooltip(move |_, cx| {
                                            cx.new(|_| crate::ui::title_bar::ControlTooltip {
                                                text: tip_name.clone().into(),
                                            })
                                            .into()
                                        })
                                        .child(thumb_el)
                                        .child(name_el),
                                    )
                                    .into_any_element()
                            })
                            .collect::<Vec<AnyElement>>()
                    },
                )
                .track_scroll(&handle)
                .size_full();
                section = section.child(div().flex_1().min_h(px(0.)).child(list));
            }
            sections.push(section.into_any_element());
        }

        div()
            .id("culling-dock")
            .absolute()
            .top(px(0.))
            .right(px(0.))
            .bottom(px(0.))
            .w(px(CULLING_DOCK_WIDTH))
            .flex()
            .flex_col()
            .bg(rgb(crate::theme::display_color(window, panel_bg)))
            .border_l_1()
            .border_color(rgba(separator))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                }),
            )
            .on_scroll(cx.listener(|_, _: &ScrollEvent, _, cx| {
                cx.stop_propagation();
            }))
            .on_pinch(cx.listener(|_, _: &gpui_kit::PinchEvent, _, cx| {
                cx.stop_propagation();
            }))
            .children(sections)
            .into_any_element()
    }

    fn render_culling_summary(
        &self,
        counts: CullCounts,
        viewport_size: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stat = |value: usize, label: String, color: u32| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .flex_1()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(color))
                        .child(value.to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(0xFFFFFFA6))
                        .child(label),
                )
        };

        let mut panel = div()
            .w(px(420.))
            .max_w(px((viewport_size.width.as_f32() - 40.).max(260.)))
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(20.))
            .rounded(px(12.))
            .bg(rgba(PANEL_BG))
            .border_1()
            .border_color(rgba(PANEL_BORDER))
            .shadow_lg()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xFFFFFF))
                    .child(t("Culling Summary")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(stat(counts.keep, t("Keep").to_string(), KEEP_TEXT))
                    .child(stat(counts.reject, t("Reject").to_string(), REJECT_TEXT))
                    .child(stat(counts.pending, t("Pending").to_string(), 0xFFFFFFCC)),
            );

        panel = panel
            .child(overlay_button(
                cx,
                "cull-save",
                t("Save Kept Images").to_string(),
                ButtonTone::Keep,
                counts.keep > 0,
                true,
                |this, cx| this.start_culling_copy(cx),
            ))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(div().flex_1().child(overlay_button(
                        cx,
                        "cull-continue",
                        t("Continue").to_string(),
                        ButtonTone::Neutral,
                        true,
                        true,
                        |this, cx| {
                            this.culling.summary_open = false;
                            cx.notify();
                        },
                    )))
                    .child(div().flex_1().child(overlay_button(
                        cx,
                        "cull-discard",
                        t("Discard Marks and Exit").to_string(),
                        ButtonTone::Neutral,
                        true,
                        true,
                        |this, cx| this.deactivate_culling(cx),
                    ))),
            );

        modal_backdrop(panel.into_any_element(), cx)
    }

    fn render_culling_progress(&self, batch: &CullingBatch, cx: &mut Context<Self>) -> AnyElement {
        let done = batch.done.min(batch.total);
        let fraction = if batch.total == 0 {
            0.0
        } else {
            done as f32 / batch.total as f32
        };
        const TRACK_WIDTH: f32 = 324.;
        let fill_width = (TRACK_WIDTH * fraction).clamp(0., TRACK_WIDTH);
        let dest_name = batch
            .dest
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let panel = div()
            .w(px(360.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(18.))
            .rounded(px(12.))
            .bg(rgba(PANEL_BG))
            .border_1()
            .border_color(rgba(PANEL_BORDER))
            .shadow_lg()
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xFFFFFF))
                    .child(tf(
                        "Copying... {}/{}",
                        &[&done.to_string(), &batch.total.to_string()],
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .text_size(px(11.))
                    .text_color(rgb(0xFFFFFF99))
                    .child(t("Save to:"))
                    .child(dest_name),
            )
            .child(
                div()
                    .w_full()
                    .h(px(6.))
                    .rounded(px(3.))
                    .bg(rgba(0xFFFFFF26))
                    .child(
                        div()
                            .w(px(fill_width))
                            .h(px(6.))
                            .rounded(px(3.))
                            .bg(rgb(ACCENT)),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0xFFFFFF99))
                    .child(t(if batch.cancel.load(Ordering::Relaxed) {
                        "Cancelling..."
                    } else {
                        "Esc to cancel"
                    })),
            );
        modal_backdrop(panel.into_any_element(), cx)
    }
}
