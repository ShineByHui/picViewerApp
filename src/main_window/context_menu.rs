use super::{ContextMenuState, MainWindow, menu_bar};
use crate::action_scope::ActionClass;
use crate::actions::{
    CopyPath, MoveToTrash, NextFile, Open, OpenContainingFolder, OpenUrl, PreviousFile, Rename,
    ShowFileInfo,
};
use crate::app_state;
use crate::menu_model::{self, CommandNode, MenuNode, ShortcutHint};
use crate::theme::icons;
use crate::ui::menu;
use crate::ui::menu::MenuEntry;
use gpui_kit::{Context, Pixels, Point, SharedString, Window};
use std::rc::Rc;

/// Shortcut hint for `key`, spelled the way this platform writes it.
///
/// Both the right-click menu and the in-window menu bar show these, so they are
/// built from one place instead of each inventing its own formatting.
fn shortcut_hint(cx: &Context<MainWindow>, key: &str) -> Option<SharedString> {
    app_state::state(cx)
        .prefs
        .shortcuts
        .get(key)
        .and_then(|values| values.first())
        .map(|value| crate::shortcut_format::readable_shortcut(value, cx.platform_info().os))
        .filter(|value| !value.is_empty())
        .map(SharedString::from)
}

/// Apply one navigation key to an open popup. `highlight` indexes the active
/// panel: the open submenu when there is one, the root otherwise. Returns the
/// action to dispatch when Enter activated a plain row; the caller then closes
/// the popup.
fn navigate_popup(
    key: &str,
    entries: &[MenuEntry],
    open_submenu: &mut Option<usize>,
    highlight: &mut Option<usize>,
) -> Option<Box<dyn gpui_kit::Action>> {
    let active: &[MenuEntry] = match *open_submenu {
        Some(index) => entries
            .get(index)
            .and_then(|entry| entry.submenu.as_deref())
            .unwrap_or(&[]),
        None => entries,
    };
    match key {
        "down" | "up" => {
            *highlight = menu::step_highlight(active, *highlight, key == "down");
        }
        "right" => {
            if open_submenu.is_none()
                && let Some(index) = *highlight
                && let Some(entry) = entries.get(index)
                && entry.enabled
                && let Some(submenu) = &entry.submenu
                && !submenu.is_empty()
            {
                *open_submenu = Some(index);
                *highlight = menu::first_highlight(submenu);
            }
        }
        "left" => {
            if let Some(index) = open_submenu.take() {
                *highlight = Some(index);
            }
        }
        "enter" => {
            if let Some(index) = *highlight
                && let Some(entry) = active.get(index)
                && entry.enabled
                && !entry.separator
            {
                if let Some(submenu) = &entry.submenu {
                    if open_submenu.is_none() && !submenu.is_empty() {
                        *open_submenu = Some(index);
                        *highlight = menu::first_highlight(submenu);
                    }
                } else if let Some(action) = &entry.action {
                    return Some(action.boxed_clone());
                }
            }
        }
        _ => {}
    }
    None
}

/// Render model rows as self-drawn menu entries.
fn model_entries(nodes: Vec<MenuNode>, cx: &Context<MainWindow>) -> Vec<MenuEntry> {
    nodes
        .into_iter()
        .map(|node| model_entry(node, cx))
        .collect()
}

fn model_entry(node: MenuNode, cx: &Context<MainWindow>) -> MenuEntry {
    match node {
        MenuNode::Separator => MenuEntry::separator(),
        MenuNode::Command(CommandNode {
            action,
            label,
            enabled,
            checked,
            icon,
            icon_image,
            shortcut,
        }) => {
            let shortcut = match shortcut {
                ShortcutHint::None => None,
                ShortcutHint::Key(key) => shortcut_hint(cx, key),
                ShortcutHint::Literal(text) => Some(SharedString::from(text)),
            };
            MenuEntry {
                label,
                icon,
                icon_image,
                shortcut,
                enabled,
                checked,
                separator: false,
                submenu: None,
                action: action.map(|action| action.boxed()),
            }
        }
        MenuNode::Submenu {
            label,
            enabled,
            icon,
            items,
        } => {
            let mut entry = MenuEntry::submenu(label, model_entries(items, cx));
            entry.enabled = enabled;
            entry.icon = icon;
            entry
        }
    }
}

impl MainWindow {
    /// Used by UI tests to assert menu labels and enablement without rendering.
    #[doc(hidden)]
    pub fn preview_context_menu_entries(&self, cx: &Context<Self>) -> Vec<MenuEntry> {
        self.context_menu_entries(cx)
    }

    fn build_context_menu_entries(&self, cx: &Context<Self>) -> Rc<Vec<MenuEntry>> {
        let mut entries = self.context_menu_entries(cx);
        crate::ui::menu::translate_entries(&mut entries);
        Rc::new(entries)
    }

    fn context_menu_state(&self, position: Point<Pixels>, cx: &Context<Self>) -> ContextMenuState {
        ContextMenuState {
            position,
            open_submenu: None,
            highlight: None,
            entries: self.build_context_menu_entries(cx),
            built_for: self.commands.clone(),
            language: app_state::state(cx).settings().language.clone(),
            path_menu: false,
        }
    }

    /// Path actions shown when the title bar is secondary-clicked (⌘-click on
    /// macOS): the app-drawn bar has no native proxy icon, so this is the
    /// shortcut to Finder and the path itself.
    fn title_path_menu_entries(&self) -> Vec<MenuEntry> {
        let platform = crate::platform::current();
        let has_file = self.session.file_path().is_some();
        vec![
            MenuEntry::action(platform.show_in_file_manager_label(), OpenContainingFolder)
                .icon(icons::FOLDER_OPEN)
                .enabled(has_file),
            MenuEntry::action("Copy Path", CopyPath)
                .icon(icons::CONTENT_COPY)
                .enabled(has_file),
        ]
    }

    fn build_title_path_menu_entries(&self) -> Rc<Vec<MenuEntry>> {
        let mut entries = self.title_path_menu_entries();
        crate::ui::menu::translate_entries(&mut entries);
        Rc::new(entries)
    }

    /// Used by UI tests to assert the title bar path menu without rendering.
    #[doc(hidden)]
    pub fn preview_title_path_menu_entries(&self) -> Vec<MenuEntry> {
        self.title_path_menu_entries()
    }

    /// Open the title bar path menu at `position`.
    pub fn open_title_path_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.session.file_path().is_none() {
            return;
        }
        self.chrome.menu_bar = None;
        self.context_menu = Some(ContextMenuState {
            position,
            open_submenu: None,
            highlight: None,
            entries: self.build_title_path_menu_entries(),
            built_for: self.commands.clone(),
            language: app_state::state(cx).settings().language.clone(),
            path_menu: true,
        });
        cx.notify();
    }

    /// Rebuild the open context menu's entries when the command state or the
    /// language changed. Hover and animation frames only move the highlight.
    pub(super) fn refresh_context_menu_entries(&mut self, cx: &mut Context<Self>) {
        let language = app_state::state(cx).settings().language.clone();
        let path_menu = self
            .context_menu
            .as_ref()
            .is_some_and(|menu| menu.path_menu);
        let stale = self
            .context_menu
            .as_ref()
            .is_some_and(|menu| menu.stale(&self.commands, &language));
        if !stale {
            return;
        }
        let entries = if path_menu {
            self.build_title_path_menu_entries()
        } else {
            self.build_context_menu_entries(cx)
        };
        if let Some(menu) = &mut self.context_menu {
            menu.entries = entries;
            menu.built_for = self.commands.clone();
            menu.language = language;
        }
    }

    pub fn preview_context_submenu(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.context_menu {
            menu.open_submenu = Some(index);
            cx.notify();
        }
    }

    pub fn open_context_menu_at(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        // Recents are pruned by the background audit started with the native
        // menus; doing it here stat()ed every recent path (often SMB) before
        // the menu could appear.
        // A menu bar dropdown and the right-click menu never share the screen.
        self.chrome.menu_bar = None;
        self.context_menu = Some(self.context_menu_state(position, cx));
        cx.notify();
    }

    pub(super) fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        self.context_menu = None;
        cx.notify();
    }

    /// Keyboard highlight of the open context menu, for tests and automation.
    pub fn context_menu_highlight(&self) -> Option<usize> {
        self.context_menu.as_ref().and_then(|menu| menu.highlight)
    }

    /// Index of the open submenu inside the context menu, for tests.
    pub fn context_menu_open_submenu(&self) -> Option<usize> {
        self.context_menu
            .as_ref()
            .and_then(|menu| menu.open_submenu)
    }

    pub fn context_menu_is_open(&self) -> bool {
        self.context_menu.is_some()
    }

    /// Arrow/Enter navigation for the open context menu or menu-bar dropdown.
    /// Called from the app-level keystroke interceptor (keymap bindings resolve
    /// before key-down listeners, so this must run ahead of them). Returns true
    /// when the key was consumed and propagation should stop.
    pub(crate) fn handle_menu_key(
        &mut self,
        keystroke: &gpui_kit::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if keystroke.modifiers.modified() {
            return false;
        }
        let key = keystroke.key.as_str();
        if !matches!(key, "up" | "down" | "left" | "right" | "enter") {
            return false;
        }
        if self.context_menu.is_some() {
            // Entries are cached per menu open; refresh only if the state
            // behind them changed since it was built.
            self.refresh_context_menu_entries(cx);
            let Some(mut menu) = self.context_menu.clone() else {
                return false;
            };
            let entries = menu.entries.clone();
            let action = navigate_popup(
                key,
                entries.as_slice(),
                &mut menu.open_submenu,
                &mut menu.highlight,
            );
            if let Some(action) = action {
                self.context_menu = None;
                window.dispatch_action(action, cx);
            } else {
                self.context_menu = Some(menu);
            }
            cx.notify();
            return true;
        }
        if self.chrome.menu_bar.is_some() {
            // Native menu bars move between top-level menus with Left/Right
            // while no nested submenu is open.
            let switching = self
                .chrome
                .menu_bar
                .as_ref()
                .is_some_and(|state| state.open_submenu.is_none())
                && matches!(key, "left" | "right");
            if switching {
                let len = menu_bar::MENU_LABELS.len();
                let index = self
                    .chrome
                    .menu_bar
                    .as_ref()
                    .map(|state| state.index)
                    .unwrap_or(0);
                let next = if key == "right" {
                    (index + 1) % len
                } else {
                    (index + len - 1) % len
                };
                self.open_menu_bar_menu(next, cx);
                return true;
            }
            self.refresh_menu_bar_entries(cx);
            let Some(mut state) = self.chrome.menu_bar.clone() else {
                return false;
            };
            let entries = state.entries.clone();
            let action = navigate_popup(
                key,
                entries.as_slice(),
                &mut state.open_submenu,
                &mut state.highlight,
            );
            if let Some(action) = action {
                self.chrome.menu_bar = None;
                window.dispatch_action(action, cx);
            } else {
                self.chrome.menu_bar = Some(state);
            }
            cx.notify();
            return true;
        }
        false
    }

    /// Snapshot the live window state the shared menu model reads.
    fn menu_context(&self, cx: &Context<Self>) -> menu_model::MenuContext {
        let state = app_state::state(cx);
        menu_model::MenuContext {
            surface: menu_model::MenuSurface::Window,
            macos: cfg!(target_os = "macos"),
            commands: self.command_state(cx),
            sync_view: state.ui.sync_view,
            sidebar_enabled: state.settings().sidebar_enabled,
            quick_bar_enabled: state.settings().quick_bar_enabled,
            inspector_open: self.inspector.open,
            save_recents: state.prefs.options.save_recents,
            recents: state.prefs.recents.iter().take(10).cloned().collect(),
            recent_folders: if state.prefs.options.save_recents {
                state.prefs.recent_folders()
            } else {
                Vec::new()
            },
        }
    }

    /// Entries for one top-level menu of the shared model, rendered for the
    /// in-window menu bar and the context menu's submenus.
    pub(super) fn menu_model_entries(&self, index: usize, cx: &Context<Self>) -> Vec<MenuEntry> {
        let context = self.menu_context(cx);
        let Some(menu) = menu_model::build_menu(index, &context) else {
            return Vec::new();
        };
        model_entries(menu.items, cx)
    }

    fn model_submenu_entries(
        &self,
        index: usize,
        context: &menu_model::MenuContext,
        cx: &Context<Self>,
    ) -> Vec<MenuEntry> {
        menu_model::build_menu(index, context)
            .map(|menu| model_entries(menu.items, cx))
            .unwrap_or_default()
    }

    pub(super) fn context_menu_entries(&self, cx: &Context<Self>) -> Vec<MenuEntry> {
        let state = app_state::state(cx);
        // Same mode-scoped policy as the full File/Edit/Go menus; the context
        // menu never offers an action its handler would refuse.
        let commands = &self.commands;
        let document = self.has_image() && commands.action_allowed(ActionClass::Document);
        let path_ops =
            self.path_action_target().is_some() && commands.action_allowed(ActionClass::PathFile);
        let nav = self.has_folder() && commands.action_allowed(ActionClass::Navigation);
        let platform = crate::platform::current();
        let sc = |key: &str| shortcut_hint(cx, key);
        let menu_model = self.menu_context(cx);

        let mut entries = vec![
            MenuEntry::action("Open...", Open)
                .icon(icons::FOLDER_OPEN)
                .shortcut(sc("open").unwrap_or_default()),
            MenuEntry::action("Open URL...", OpenUrl)
                .icon(icons::LINK)
                .shortcut(sc("openurl").unwrap_or_default()),
        ];
        if state.prefs.options.save_recents {
            entries.push(model_entry(menu_model::recent_submenu(&menu_model), cx));
            entries.push(model_entry(
                menu_model::recent_folders_submenu(&menu_model),
                cx,
            ));
        }
        entries.extend([
            model_entry(menu_model::open_with_submenu(&menu_model, path_ops), cx),
            MenuEntry::action(platform.show_in_file_manager_label(), OpenContainingFolder)
                .icon(icons::FOLDER_OPEN)
                .enabled(path_ops),
            MenuEntry::action("Show File Info", ShowFileInfo)
                .icon(icons::INFO)
                .shortcut(sc("showfileinfo").unwrap_or_default())
                .checked(self.inspector.open)
                .enabled(document),
            MenuEntry::separator(),
            MenuEntry::action("Rename...", Rename)
                .icon(icons::EDIT)
                .shortcut(sc("rename").unwrap_or_default())
                .enabled(path_ops),
            MenuEntry::action(platform.move_to_trash_label(), MoveToTrash)
                .icon(icons::DELETE)
                .shortcut(sc("delete").unwrap_or_default())
                .enabled(path_ops),
            MenuEntry::separator(),
            MenuEntry::action("Next File", NextFile)
                .icon(icons::NEXT)
                .shortcut(sc("nextfile").unwrap_or_default())
                .enabled(nav),
            MenuEntry::action("Previous File", PreviousFile)
                .icon(icons::PREV)
                .shortcut(sc("previousfile").unwrap_or_default())
                .enabled(nav),
            MenuEntry::separator(),
            MenuEntry::submenu("View", self.model_submenu_entries(2, &menu_model, cx))
                .icon(icons::IMAGE),
            MenuEntry::submenu("Tools", self.model_submenu_entries(4, &menu_model, cx))
                .icon(icons::TUNE),
            MenuEntry::submenu("Help", self.model_submenu_entries(5, &menu_model, cx))
                .icon(icons::HELP),
        ]);
        entries
    }

    fn has_folder(&self) -> bool {
        self.session
            .folder
            .as_ref()
            .map(|folder| !folder.is_empty())
            .unwrap_or(false)
    }
}
