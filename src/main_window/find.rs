//! In-window file finder.
//!
//! Filters the current folder by file name instead of scrolling the sidebar.
//! Matching lives in `Folder::find_matches`; this module owns the overlay
//! state, the keyboard contract and the drawing.

use gpui_kit::{
    AnyElement, ClipboardEntry, Context, FocusHandle, KeyDownEvent, MouseDownEvent, Window, div,
    px, rgb,
};

use super::{
    InteractiveElement, IntoElement, MainWindow, ParentElement, RenderSettings, Styled, menu_bar,
};
use crate::folder::Folder;
use crate::theme::Palette;
use gpui_kit::{MouseButton, ScrollEvent};

/// Rows drawn in the overlay. The finder is a picker, not a directory listing;
/// the sidebar already covers browsing.
const MAX_RESULTS: usize = 8;
/// Matches computed per keystroke: slightly more than drawn so the visible rows
/// stay put while the query grows.
const MATCH_BUDGET: usize = 64;
/// Cap on the query so a pasted blob cannot stall matching.
const MAX_QUERY_CHARS: usize = 120;
const PANEL_WIDTH: f32 = 460.;
const ROW_HEIGHT: f32 = 26.;

/// First row to draw so the selected row stays inside the visible window.
///
/// The match list holds `MATCH_BUDGET` entries but only `MAX_RESULTS` are
/// drawn; without scrolling, Up/Down would move the highlight off screen.
fn window_start(selected: usize) -> usize {
    selected.saturating_sub(MAX_RESULTS - 1)
}

/// Characters of the query drawn before it has to be clipped.
///
/// 13 px text is at most ~13 px wide per glyph, so 32 characters plus the
/// ellipsis stay inside `PANEL_WIDTH` even for CJK names; without a bound the
/// text (and the caret behind it) is simply cut off by the panel.
const MAX_VISIBLE_QUERY_CHARS: usize = 32;

/// Split a query into the ellipsis marker and the part worth drawing.
///
/// Returns an empty marker when the whole query fits, so the caller can render
/// the common case unchanged.
fn visible_query(query: &str) -> (&'static str, String) {
    let count = query.chars().count();
    if count <= MAX_VISIBLE_QUERY_CHARS {
        return ("", query.to_string());
    }
    let tail = query
        .chars()
        .skip(count - MAX_VISIBLE_QUERY_CHARS)
        .collect();
    ("…", tail)
}

#[derive(Default)]
pub(super) struct Finder {
    open: bool,
    query: String,
    selected: usize,
    matches: Vec<usize>,
    focus_handle: Option<FocusHandle>,
}

pub(super) enum FindKey {
    Ignored,
    /// The query or the selection changed; redraw.
    Edited,
    Step(isize),
    Commit,
    Cancel,
    Paste,
}

impl Finder {
    pub(super) fn new(cx: &mut Context<MainWindow>) -> Self {
        Self {
            focus_handle: Some(cx.focus_handle()),
            ..Self::default()
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn query(&self) -> &str {
        &self.query
    }

    pub(super) fn selected(&self) -> usize {
        self.selected
    }

    pub(super) fn matches(&self) -> &[usize] {
        &self.matches
    }

    pub(super) fn focus(&self) -> Option<&FocusHandle> {
        self.focus_handle.as_ref()
    }

    pub(super) fn open(&mut self, folder: Option<&Folder>) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
        self.refresh(folder);
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.matches.clear();
        self.selected = 0;
    }

    /// Folder index of the selected row, or `None` when nothing matches.
    pub(super) fn selected_entry(&self) -> Option<usize> {
        self.matches.get(self.selected).copied()
    }

    pub(super) fn step(&mut self, delta: isize) {
        if self.matches.is_empty() {
            return;
        }
        let len = self.matches.len() as isize;
        self.selected = ((self.selected as isize + delta).rem_euclid(len)) as usize;
    }

    /// Append paste/clipboard text; returns whether the query changed.
    pub(super) fn push_str(&mut self, text: &str, folder: Option<&Folder>) -> bool {
        let mut changed = false;
        for ch in text.chars() {
            if ch.is_control() {
                continue;
            }
            if self.query.chars().count() >= MAX_QUERY_CHARS {
                break;
            }
            self.query.push(ch);
            changed = true;
        }
        if changed {
            self.refresh(folder);
        }
        changed
    }

    pub(super) fn key(&mut self, event: &KeyDownEvent, folder: Option<&Folder>) -> FindKey {
        if !self.open {
            return FindKey::Ignored;
        }
        let keystroke = &event.keystroke;
        let command = keystroke.modifiers.platform;
        match keystroke.key.as_str() {
            "escape" => FindKey::Cancel,
            "enter" => FindKey::Commit,
            "up" => FindKey::Step(-1),
            "down" => FindKey::Step(1),
            "v" if command => FindKey::Paste,
            "backspace" => {
                if self.query.pop().is_some() {
                    self.refresh(folder);
                }
                FindKey::Edited
            }
            _ => {
                if command || keystroke.modifiers.control || keystroke.modifiers.alt {
                    return FindKey::Ignored;
                }
                let Some(text) = &keystroke.key_char else {
                    return FindKey::Ignored;
                };
                if self.push_str(text, folder) {
                    FindKey::Edited
                } else {
                    FindKey::Ignored
                }
            }
        }
    }

    fn refresh(&mut self, folder: Option<&Folder>) {
        self.matches = folder
            .map(|folder| folder.find_matches(&self.query, MATCH_BUDGET))
            .unwrap_or_default();
        self.selected = 0;
    }
}

impl MainWindow {
    pub(super) fn open_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.folder.is_none() {
            return;
        }
        self.stop_slideshow(cx);
        self.find.open(self.session.folder.as_ref());
        if let Some(focus) = self.find.focus().cloned() {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    pub(super) fn close_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.find.is_open() {
            return;
        }
        self.find.close();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn finder_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.session.folder.as_ref();
        match self.find.key(event, folder) {
            FindKey::Ignored => return,
            FindKey::Edited => {}
            FindKey::Step(delta) => self.find.step(delta),
            FindKey::Paste => {
                if let Some(text) = finder_clipboard_text(cx) {
                    self.find.push_str(&text, self.session.folder.as_ref());
                }
            }
            FindKey::Commit => {
                if let Some(index) = self.find.selected_entry() {
                    let path = self
                        .session
                        .folder
                        .as_ref()
                        .and_then(|folder| folder.entries().get(index).cloned());
                    if let Some(path) = path {
                        if let Some(folder) = self.session.folder.as_mut() {
                            folder.select(&path);
                        }
                        self.stop_slideshow(cx);
                        self.open_path(path, false, cx);
                    }
                }
                self.find.close();
                window.focus(&self.focus_handle, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            FindKey::Cancel => {
                self.find.close();
                window.focus(&self.focus_handle, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }
        cx.notify();
        // Swallow the keystroke: while the field is open, letters belong to the
        // query, not to the viewer's single-key shortcuts.
        cx.stop_propagation();
    }

    pub(super) fn render_finder(
        &self,
        settings: &RenderSettings,
        palette: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.find.is_open() {
            return None;
        }
        let focus = self.find.focus()?.clone();
        let query = self.find.query();
        let empty = query.is_empty();

        let input = {
            let mut row = div()
                .h(px(38.))
                .px(px(12.))
                .flex()
                .items_center()
                .overflow_hidden()
                .text_size(px(13.))
                .text_color(rgb(if empty {
                    palette.disabled_text
                } else {
                    palette.text
                }));
            // The field is append-only and has no horizontal scrolling, so a
            // query longer than the panel is shown as `…` plus its tail: the
            // head is the part the user already knows, and the caret has to sit
            // next to the character being typed.
            let (ellipsis, tail) = visible_query(query);
            if empty {
                row = row.child(crate::i18n::t("Type to filter files").to_string());
            } else {
                if !ellipsis.is_empty() {
                    row = row.child(
                        div()
                            .text_color(rgb(palette.secondary_text))
                            .child(ellipsis),
                    );
                }
                row = row.child(tail);
            }
            // Static caret: the finder always appends, so the caret never moves.
            row = row.child(div().w(px(1.5)).h(px(15.)).bg(rgb(palette.text)));
            row
        };

        let body = if empty {
            None
        } else if self.find.matches().is_empty() {
            Some(
                div()
                    .h(px(ROW_HEIGHT))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .text_color(rgb(palette.secondary_text))
                    .child(crate::i18n::t("No matching files").to_string()),
            )
        } else {
            let mut list = div().flex().flex_col();
            // The match list holds far more entries than the overlay draws, and
            // Up/Down can reach all of them. Scroll the window so the selected
            // row is always among the visible ones.
            let selected = self.find.selected();
            let first = window_start(selected);
            for (row, &index) in self
                .find
                .matches()
                .iter()
                .enumerate()
                .skip(first)
                .take(MAX_RESULTS)
            {
                let Some(entry) = self
                    .session
                    .folder
                    .as_ref()
                    .and_then(|folder| folder.entries().get(index))
                else {
                    continue;
                };
                let name = entry
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut item = div()
                    .h(px(ROW_HEIGHT))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(12.))
                    .text_color(rgb(palette.text));
                if row == selected {
                    item = item.bg(gpui_kit::rgba((palette.accent << 8) | 0x33));
                }
                list = list.child(
                    item.child(div().flex_1().overflow_hidden().child(name))
                        .child(div().text_color(rgb(palette.secondary_text)).child(format!(
                            "{}/{}",
                            index + 1,
                            self.folder_len()
                        ))),
                );
            }
            Some(list)
        };

        let mut panel = div()
            .w(px(PANEL_WIDTH))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(palette.separator))
            .bg(rgb(palette.content_bg))
            .overflow_hidden()
            .shadow_lg()
            .track_focus(&focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.finder_key(event, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    // Clicks inside the panel must not reach the dismiss overlay.
                    cx.stop_propagation();
                }),
            )
            .child(input);
        if let Some(body) = body {
            panel = panel
                .child(div().h(px(1.)).bg(rgb(palette.separator)))
                .child(body);
        }

        let top = crate::ui::title_bar::main_inset(window, settings.hide_titlebar)
            + menu_bar::inset(settings.menu_bar_enabled)
            + 16.;

        Some(
            div()
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .right(px(0.))
                .bottom(px(0.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, window, cx| {
                        this.close_finder(window, cx);
                    }),
                )
                .on_scroll(cx.listener(|_, _: &ScrollEvent, _, cx| {
                    // The overlay sits on top; the wheel must not zoom the image
                    // behind it while the user is typing.
                    cx.stop_propagation();
                }))
                .child(
                    div()
                        .absolute()
                        .top(px(top))
                        .left(px(0.))
                        .right(px(0.))
                        .flex()
                        .justify_center()
                        .child(panel),
                )
                .into_any_element(),
        )
    }

    fn folder_len(&self) -> usize {
        self.session
            .folder
            .as_ref()
            .map(Folder::len)
            .unwrap_or_default()
    }
}

/// Plain text on the clipboard, folded onto one line.
fn finder_clipboard_text(cx: &mut Context<MainWindow>) -> Option<String> {
    let item = cx.read_from_clipboard()?;
    let text = item.entries.into_iter().find_map(|entry| match entry {
        ClipboardEntry::String(text) => Some(text.text),
        _ => None,
    })?;
    let text: String = text
        .chars()
        .filter(|character| *character != '\r' && *character != '\n')
        .collect();
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::{MAX_VISIBLE_QUERY_CHARS, visible_query, window_start};

    #[test]
    fn the_selected_row_stays_inside_the_visible_window() {
        // Rows 0..=7 fit on the first page.
        assert_eq!(window_start(0), 0);
        assert_eq!(window_start(7), 0);
        // Row 8 scrolls the list by exactly one.
        assert_eq!(window_start(8), 1);
        // The last budgeted match still shows at the bottom.
        assert_eq!(window_start(63), 56);
    }

    #[test]
    fn a_query_that_fits_is_drawn_whole() {
        let (ellipsis, tail) = visible_query("family");
        assert!(ellipsis.is_empty());
        assert_eq!(tail, "family");
    }

    #[test]
    fn a_long_query_keeps_its_tail_and_marks_the_head_as_missing() {
        let query = "a".repeat(MAX_VISIBLE_QUERY_CHARS + 8);
        let (ellipsis, tail) = visible_query(&query);
        assert_eq!(ellipsis, "…");
        assert_eq!(tail.chars().count(), MAX_VISIBLE_QUERY_CHARS);
        assert_eq!(tail, "a".repeat(MAX_VISIBLE_QUERY_CHARS));
    }

    #[test]
    fn the_tail_is_counted_in_characters_not_bytes() {
        // 40 CJK characters are 120 bytes; counting bytes would cut the tail to
        // a third of what fits on screen.
        let query = "照片".repeat(20);
        let (_, tail) = visible_query(&query);
        assert_eq!(tail.chars().count(), MAX_VISIBLE_QUERY_CHARS);
        assert!(tail.ends_with("照片"), "the newest characters stay visible");
    }
}
