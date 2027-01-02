use std::{cell::RefCell, path::Path};

use super::{ContextMenuState, MainWindow, menu_bar};
use crate::action_scope::ActionClass;
use crate::actions::{
    About, ClearRecents, CloseWindow, Copy, CopyPath, Crop, DecreaseSpeed, DeletePermanently,
    FindFile, FirstFile, Flip, IncreaseSpeed, LastFile, Mirror, MoveToTrash, NewWindow, NextFile,
    NextFrame, Open, OpenContainingFolder, OpenCrashReports, OpenLogFolder, OpenUrl, OpenWith0,
    OpenWith1, OpenWith2, OpenWith3, OpenWith4, OpenWith5, OpenWith6, OpenWith7, OpenWithOther,
    OriginalSize, Paste, Pause, PreviousFile, Quit, RandomFile, Recent1, Recent2, Recent3, Recent4,
    Recent5, Recent6, Recent7, Recent8, Recent9, Recent10, RecentFolder1, RecentFolder2,
    RecentFolder3, RecentFolder4, RecentFolder5, RecentFolder6, RecentFolder7, RecentFolder8,
    RecentFolder9, RecentFolder10, ReloadFile, Rename, ResetSpeed, ResetZoom, RestoreFromTrash,
    RotateLeft, RotateRight, SaveFrameAs, SaveImageAs, Settings, ShowFileInfo, ToggleAlwaysOnTop,
    ToggleCompare, ToggleCulling, ToggleFullScreen, ToggleGallery, ToggleLoupe, ToggleQuickBar,
    ToggleSidebar, ToggleSlideshow, ToggleSyncView, Welcome, ZoomIn, ZoomOut,
};
use crate::app_state;
use crate::frame_bridge::gpu;
use crate::theme::icons;
use crate::ui::menu;
use crate::ui::menu::MenuEntry;
use gpui_kit::{Context, Pixels, Point, RenderImage, SharedString, Window};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// Rendered file/app icon images, keyed by path.
///
/// Menu entries are rebuilt on every frame while the menu is open; without this
/// cache each frame would create a fresh `RenderImage`, run the ICC conversion
/// again and upload another atlas tile. The map is bounded because recents
/// change over time.
fn cached_icon_image(
    path: &Path,
    load: impl FnOnce() -> Option<(u32, u32, Vec<u8>)>,
) -> Option<Arc<RenderImage>> {
    thread_local! {
        static ICONS: RefCell<HashMap<PathBuf, Option<Arc<RenderImage>>>> =
            RefCell::new(HashMap::new());
    }
    ICONS.with(|cache| {
        if let Some(icon) = cache.borrow().get(path) {
            return icon.clone();
        }
        let icon = load()
            .and_then(|(width, height, rgba)| {
                crate::image_document::render_image_from_rgba(width, height, rgba)
            })
            .map(|frame| gpu(&frame));
        let mut cache = cache.borrow_mut();
        if cache.len() >= 64 {
            // Drop one entry instead of clearing the map: a full clear makes
            // the next menu open re-decode and re-upload every icon.
            if let Some(key) = cache.keys().next().cloned() {
                cache.remove(&key);
            }
        }
        cache.insert(path.to_path_buf(), icon.clone());
        icon
    })
}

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

    pub(super) fn open_with_entry(
        index: usize,
        name: &str,
        icon: Option<Arc<RenderImage>>,
    ) -> MenuEntry {
        let action: Box<dyn gpui_kit::Action> = match index {
            0 => Box::new(OpenWith0),
            1 => Box::new(OpenWith1),
            2 => Box::new(OpenWith2),
            3 => Box::new(OpenWith3),
            4 => Box::new(OpenWith4),
            5 => Box::new(OpenWith5),
            6 => Box::new(OpenWith6),
            _ => Box::new(OpenWith7),
        };
        MenuEntry {
            label: name.into(),
            icon: icon.is_none().then_some(icons::OPEN_IN_NEW),
            icon_image: icon,
            shortcut: None,
            enabled: true,
            checked: false,
            separator: false,
            submenu: None,
            action: Some(action),
        }
    }

    /// "Open Recent" contents: the stored list, or a disabled placeholder when
    /// nothing has been opened yet.
    pub(super) fn recent_menu_entries(&self, cx: &Context<Self>) -> Vec<MenuEntry> {
        let state = app_state::state(cx);
        let platform = crate::platform::current();
        if !state.prefs.options.save_recents || state.prefs.recents.is_empty() {
            return vec![
                MenuEntry {
                    label: "Empty".into(),
                    icon: None,
                    icon_image: None,
                    shortcut: None,
                    enabled: false,
                    checked: false,
                    separator: false,
                    submenu: None,
                    action: None,
                },
                MenuEntry::separator(),
                MenuEntry::action("Clear Menu", ClearRecents).icon(icons::DELETE),
            ];
        }

        let mut entries = Vec::new();
        for (index, recent) in state.prefs.recents.iter().take(10).enumerate() {
            let action: Box<dyn gpui_kit::Action> = match index {
                0 => Box::new(Recent1),
                1 => Box::new(Recent2),
                2 => Box::new(Recent3),
                3 => Box::new(Recent4),
                4 => Box::new(Recent5),
                5 => Box::new(Recent6),
                6 => Box::new(Recent7),
                7 => Box::new(Recent8),
                8 => Box::new(Recent9),
                _ => Box::new(Recent10),
            };
            let icon = cached_icon_image(Path::new(&recent.path), || {
                platform.file_icon_rgba(Path::new(&recent.path))
            });
            entries.push(MenuEntry {
                label: recent.name.clone().into(),
                icon: icon.is_none().then_some(icons::IMAGE),
                icon_image: icon,
                shortcut: None,
                enabled: true,
                checked: false,
                separator: false,
                submenu: None,
                action: Some(action),
            });
        }
        entries.push(MenuEntry::separator());
        entries.push(MenuEntry::action("Clear Menu", ClearRecents).icon(icons::DELETE));
        entries
    }

    /// "Recent Folders" contents: each folder from the per-folder history,
    /// reopening the last file seen in it, or a disabled placeholder when
    /// nothing has been opened yet.
    pub(super) fn recent_folders_menu_entries(&self, cx: &Context<Self>) -> Vec<MenuEntry> {
        let state = app_state::state(cx);
        let platform = crate::platform::current();
        let mut entries = Vec::new();
        if state.prefs.options.save_recents {
            for (index, folder) in state
                .prefs
                .recent_folders()
                .into_iter()
                .take(10)
                .enumerate()
            {
                let action: Box<dyn gpui_kit::Action> = match index {
                    0 => Box::new(RecentFolder1),
                    1 => Box::new(RecentFolder2),
                    2 => Box::new(RecentFolder3),
                    3 => Box::new(RecentFolder4),
                    4 => Box::new(RecentFolder5),
                    5 => Box::new(RecentFolder6),
                    6 => Box::new(RecentFolder7),
                    7 => Box::new(RecentFolder8),
                    8 => Box::new(RecentFolder9),
                    _ => Box::new(RecentFolder10),
                };
                let icon = cached_icon_image(Path::new(&folder.folder), || {
                    platform.file_icon_rgba(Path::new(&folder.folder))
                });
                entries.push(MenuEntry {
                    label: folder.name.into(),
                    icon: icon.is_none().then_some(icons::FOLDER_OPEN),
                    icon_image: icon,
                    shortcut: None,
                    enabled: true,
                    checked: false,
                    separator: false,
                    submenu: None,
                    action: Some(action),
                });
            }
        }
        if entries.is_empty() {
            entries.push(MenuEntry {
                label: "Empty".into(),
                icon: None,
                icon_image: None,
                shortcut: None,
                enabled: false,
                checked: false,
                separator: false,
                submenu: None,
                action: None,
            });
        }
        entries.push(MenuEntry::separator());
        entries.push(MenuEntry::action("Clear Menu", ClearRecents).icon(icons::DELETE));
        entries
    }

    /// Applications registered for the current file, like qView's
    /// `buildOpenWithMenu`.
    pub(super) fn open_with_menu_entries(&self) -> Vec<MenuEntry> {
        let platform = crate::platform::current();
        let target = self.path_action_target();
        let mut entries = Vec::new();
        if let Some(path) = target.as_deref() {
            let apps = platform.list_open_with_apps(path, Some(8));
            for (index, app) in apps.iter().take(8).enumerate() {
                let icon = cached_icon_image(&app.path, || platform.app_icon_rgba(&app.path));
                entries.push(Self::open_with_entry(index, &app.name, icon));
            }
            if !entries.is_empty() {
                entries.push(MenuEntry::separator());
            }
        }
        entries.push(
            MenuEntry::action("Other...", OpenWithOther)
                .icon(icons::OPEN_IN_NEW)
                .enabled(target.is_some() && self.commands.action_allowed(ActionClass::PathFile)),
        );
        entries
    }

    /// qView's File menu.
    pub(super) fn file_menu_entries(&self, cx: &Context<Self>) -> Vec<MenuEntry> {
        let state = app_state::state(cx);
        // Mode-scoped action policy (see `action_scope`): the same table that
        // guards the handlers decides what the menu may offer. Document
        // commands need the viewer; path commands follow the gallery
        // selection while the grid is up and are blocked during culling.
        let commands = &self.commands;
        let document = self.has_image() && commands.action_allowed(ActionClass::Document);
        let path_ops =
            self.path_action_target().is_some() && commands.action_allowed(ActionClass::PathFile);
        let platform = crate::platform::current();
        let sc = |key: &str| shortcut_hint(cx, key);

        let mut entries = vec![
            MenuEntry::action("New Window", NewWindow)
                .shortcut(sc("newwindow").unwrap_or_default()),
            MenuEntry::action("Open...", Open)
                .icon(icons::FOLDER_OPEN)
                .shortcut(sc("open").unwrap_or_default()),
            MenuEntry::action("Open URL...", OpenUrl)
                .icon(icons::LINK)
                .shortcut(sc("openurl").unwrap_or_default()),
        ];
        if state.prefs.options.save_recents {
            entries.push(
                MenuEntry::submenu("Open Recent", self.recent_menu_entries(cx))
                    .icon(icons::HISTORY),
            );
            entries.push(
                MenuEntry::submenu("Recent Folders", self.recent_folders_menu_entries(cx))
                    .icon(icons::FOLDER_OPEN),
            );
        }
        entries.extend([
            MenuEntry::action("Reload File", ReloadFile)
                .shortcut(sc("reloadfile").unwrap_or_default())
                .enabled(document),
            MenuEntry::action("Close Window", CloseWindow)
                .shortcut(sc("closewindow").unwrap_or_default()),
            MenuEntry::separator(),
            MenuEntry::submenu("Open With", self.open_with_menu_entries())
                .icon(icons::OPEN_IN_NEW)
                .enabled(path_ops),
            MenuEntry::action(platform.show_in_file_manager_label(), OpenContainingFolder)
                .icon(icons::FOLDER_OPEN)
                .enabled(path_ops),
            MenuEntry::action("Show File Info", ShowFileInfo)
                .icon(icons::INFO)
                .shortcut(sc("showfileinfo").unwrap_or_default())
                .checked(self.inspector.open)
                .enabled(document),
            MenuEntry::separator(),
            MenuEntry::action("Quit", Quit).shortcut(sc("quit").unwrap_or_default()),
        ]);
        entries
    }

    /// qView's Edit menu: undo/redo the last trash operation plus clipboard and
    /// file mutations.
    pub(super) fn edit_menu_entries(&self, cx: &Context<Self>) -> Vec<MenuEntry> {
        let commands = &self.commands;
        let document = self.has_image() && commands.action_allowed(ActionClass::Document);
        let path_ops =
            self.path_action_target().is_some() && commands.action_allowed(ActionClass::PathFile);
        let history = commands.has_undo && commands.action_allowed(ActionClass::TrashHistory);
        let platform = crate::platform::current();
        let sc = |key: &str| shortcut_hint(cx, key);

        vec![
            MenuEntry::action(platform.restore_label(), RestoreFromTrash)
                .icon(icons::UNDO)
                .shortcut(sc("undo").unwrap_or_default())
                .enabled(history),
            MenuEntry::separator(),
            MenuEntry::action("Copy", Copy)
                .icon(icons::CONTENT_COPY)
                .shortcut(sc("copy").unwrap_or_default())
                .enabled(document),
            MenuEntry::action("Paste", Paste)
                .icon(icons::CONTENT_PASTE)
                .shortcut(sc("paste").unwrap_or_default())
                .enabled(commands.action_allowed(ActionClass::Global)),
            MenuEntry::action("Rename...", Rename)
                .icon(icons::EDIT)
                .shortcut(sc("rename").unwrap_or_default())
                .enabled(path_ops),
            MenuEntry::separator(),
            MenuEntry::action(platform.move_to_trash_label(), MoveToTrash)
                .icon(icons::DELETE)
                .shortcut(sc("delete").unwrap_or_default())
                .enabled(path_ops),
            MenuEntry::action("Delete Permanently", DeletePermanently)
                .shortcut(sc("deletepermanent").unwrap_or_default())
                .enabled(path_ops),
        ]
    }

    /// qView's View menu.
    pub(super) fn view_menu_entries(&self, cx: &Context<Self>) -> Vec<MenuEntry> {
        let blocked = self.commands.blocked();
        // Zoom stays available in culling (inspect at 100%); everything that
        // edits the document needs the plain viewer / compare panes.
        let zoom = self.has_image() && self.commands.action_allowed(ActionClass::Zoom);
        let document = self.has_image() && self.commands.action_allowed(ActionClass::Document);
        let culling_active = self.culling.active;
        let fullscreen = self.commands.fullscreen;
        let sc = |key: &str| shortcut_hint(cx, key);

        vec![
            MenuEntry::action("Zoom In", ZoomIn)
                .icon(icons::ZOOM_IN)
                .shortcut(sc("zoomin").unwrap_or_default())
                .enabled(zoom),
            MenuEntry::action("Zoom Out", ZoomOut)
                .icon(icons::ZOOM_OUT)
                .shortcut(sc("zoomout").unwrap_or_default())
                .enabled(zoom),
            MenuEntry::action("Reset Zoom", ResetZoom)
                .shortcut(sc("resetzoom").unwrap_or_default())
                .enabled(zoom),
            MenuEntry::action("Original Size", OriginalSize)
                .shortcut(sc("originalsize").unwrap_or_default())
                .enabled(zoom),
            MenuEntry::separator(),
            MenuEntry::action("Crop", Crop)
                .shortcut(sc("crop").unwrap_or_default())
                .enabled(document),
            MenuEntry::action("Rotate Right", RotateRight)
                .icon(icons::ROTATE_RIGHT)
                .shortcut(sc("rotateright").unwrap_or_default())
                .enabled(document),
            MenuEntry::action("Rotate Left", RotateLeft)
                .icon(icons::ROTATE_LEFT)
                .shortcut(sc("rotateleft").unwrap_or_default())
                .enabled(document),
            MenuEntry::separator(),
            MenuEntry::action("Mirror", Mirror)
                .shortcut(sc("mirror").unwrap_or_default())
                .enabled(document),
            MenuEntry::action("Flip", Flip)
                .shortcut(sc("flip").unwrap_or_default())
                .enabled(document),
            MenuEntry::separator(),
            MenuEntry::action("Always on Top", ToggleAlwaysOnTop)
                .icon(icons::PUSH_PIN)
                .checked(self.always_on_top),
            MenuEntry::action("Sync View", ToggleSyncView)
                .icon(icons::SYNC)
                .checked(app_state::state(cx).ui.sync_view),
            MenuEntry::action("Sidebar", ToggleSidebar)
                .icon(icons::VIEW_SIDEBAR)
                .checked(app_state::state(cx).settings().sidebar_enabled),
            MenuEntry::action("Quick Action Bar", ToggleQuickBar)
                .icon(icons::DOCK)
                .checked(app_state::state(cx).settings().quick_bar_enabled),
            MenuEntry::action("Gallery", ToggleGallery)
                .icon(icons::GRID_VIEW)
                .checked(self.gallery.active)
                .enabled(
                    (self.commands.has_folder || self.commands.has_file)
                        && !blocked
                        && !culling_active,
                ),
            MenuEntry::action("Compare", ToggleCompare)
                .icon(icons::COMPARE)
                .checked(self.compare.active)
                .enabled(self.commands.compare_available && !blocked && !culling_active),
            MenuEntry::action("Culling", ToggleCulling)
                .icon(icons::RULE)
                .shortcut("S")
                .checked(self.culling.active)
                .enabled(self.commands.culling_available && !blocked),
            MenuEntry::action("Loupe", ToggleLoupe)
                .icon(icons::SEARCH)
                .shortcut("L")
                .checked(self.loupe.active)
                .enabled(
                    self.has_image()
                        && !blocked
                        && !self.gallery.active
                        && !self.compare.active
                        && !culling_active,
                ),
            MenuEntry::separator(),
            MenuEntry::action(
                if fullscreen {
                    "Exit Full Screen"
                } else {
                    "Enter Full Screen"
                },
                ToggleFullScreen,
            )
            .icon(if fullscreen {
                icons::FULLSCREEN_EXIT
            } else {
                icons::FULLSCREEN
            }),
        ]
    }

    /// qView's Go menu.
    pub(super) fn go_menu_entries(&self, cx: &Context<Self>) -> Vec<MenuEntry> {
        // Finding a file is a folder-wide lookup (allowed in the grid and
        // culling too); walking to first/previous/next/last/random is the
        // viewer's own navigation and belongs to the plain viewer.
        let find = self.has_folder() && self.commands.action_allowed(ActionClass::Global);
        let nav = self.has_folder() && self.commands.action_allowed(ActionClass::Navigation);
        let sc = |key: &str| shortcut_hint(cx, key);

        vec![
            MenuEntry::action("Find File", FindFile)
                .icon(icons::SEARCH)
                .shortcut(sc("find").unwrap_or_default())
                .enabled(find),
            MenuEntry::action("First File", FirstFile)
                .icon(icons::FIRST)
                .shortcut(sc("firstfile").unwrap_or_default())
                .enabled(nav),
            MenuEntry::action("Previous File", PreviousFile)
                .icon(icons::PREV)
                .shortcut(sc("previousfile").unwrap_or_default())
                .enabled(nav),
            MenuEntry::action("Next File", NextFile)
                .icon(icons::NEXT)
                .shortcut(sc("nextfile").unwrap_or_default())
                .enabled(nav),
            MenuEntry::action("Last File", LastFile)
                .icon(icons::LAST)
                .shortcut(sc("lastfile").unwrap_or_default())
                .enabled(nav),
            MenuEntry::action("Random File", RandomFile)
                .icon(icons::SHUFFLE)
                .shortcut(sc("randomfile").unwrap_or_default())
                .enabled(nav),
        ]
    }

    /// qView's Tools menu: animation playback, slideshow and Settings.
    pub(super) fn tools_menu_entries(&self, cx: &Context<Self>) -> Vec<MenuEntry> {
        let commands = &self.commands;
        let document = self.has_image() && commands.action_allowed(ActionClass::Document);
        // Slideshow advances through the folder, so it follows the viewer
        // navigation scope (blocked in the grid and in culling).
        let folder = self.has_folder() && commands.action_allowed(ActionClass::Navigation);
        let animation = self
            .session
            .document
            .as_ref()
            .map(|document| document.is_animated())
            .unwrap_or(false)
            && commands.action_allowed(ActionClass::Document);
        let sc = |key: &str| shortcut_hint(cx, key);

        vec![
            MenuEntry::action("Save Image As...", SaveImageAs)
                .icon(icons::SAVE)
                .enabled(document),
            MenuEntry::action("Save Frame As...", SaveFrameAs)
                .icon(icons::SAVE)
                .shortcut(sc("saveframeas").unwrap_or_default())
                .enabled(animation),
            MenuEntry::action(
                if self.playback.animation_paused {
                    "Resume"
                } else {
                    "Pause"
                },
                Pause,
            )
            .icon(if self.playback.animation_paused {
                icons::PLAY
            } else {
                icons::PAUSE
            })
            .shortcut(sc("pause").unwrap_or_default())
            .enabled(animation),
            MenuEntry::action("Next Frame", NextFrame)
                .shortcut(sc("nextframe").unwrap_or_default())
                .enabled(animation),
            MenuEntry::separator(),
            MenuEntry::action("Decrease Speed", DecreaseSpeed)
                .shortcut(sc("decreasespeed").unwrap_or_default())
                .enabled(animation),
            MenuEntry::action("Reset Speed", ResetSpeed)
                .shortcut(sc("resetspeed").unwrap_or_default())
                .enabled(animation),
            MenuEntry::action("Increase Speed", IncreaseSpeed)
                .shortcut(sc("increasespeed").unwrap_or_default())
                .enabled(animation),
            MenuEntry::separator(),
            MenuEntry::action(
                if self.playback.active {
                    "Stop Slideshow"
                } else {
                    "Start Slideshow"
                },
                ToggleSlideshow,
            )
            .icon(icons::PLAY)
            .enabled(folder),
            MenuEntry::action("Settings...", Settings)
                .icon(icons::SETTINGS)
                .shortcut(sc("options").unwrap_or_default()),
        ]
    }

    /// qView's Help menu.
    pub(super) fn help_menu_entries(&self) -> Vec<MenuEntry> {
        vec![
            MenuEntry::action("About", About).icon(icons::INFO),
            MenuEntry::action("Welcome", Welcome).icon(icons::HELP_OUTLINE),
            MenuEntry::action("Open Log Folder", OpenLogFolder).icon(icons::FOLDER_OPEN),
            MenuEntry::action("Open Crash Reports", OpenCrashReports).icon(icons::FOLDER_OPEN),
        ]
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

        let mut entries = vec![
            MenuEntry::action("Open...", Open)
                .icon(icons::FOLDER_OPEN)
                .shortcut(sc("open").unwrap_or_default()),
            MenuEntry::action("Open URL...", OpenUrl)
                .icon(icons::LINK)
                .shortcut(sc("openurl").unwrap_or_default()),
        ];
        if state.prefs.options.save_recents {
            entries.push(
                MenuEntry::submenu("Open Recent", self.recent_menu_entries(cx))
                    .icon(icons::HISTORY),
            );
            entries.push(
                MenuEntry::submenu("Recent Folders", self.recent_folders_menu_entries(cx))
                    .icon(icons::FOLDER_OPEN),
            );
        }
        entries.extend([
            MenuEntry::submenu("Open With", self.open_with_menu_entries())
                .icon(icons::OPEN_IN_NEW)
                .enabled(path_ops),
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
            MenuEntry::submenu("View", self.view_menu_entries(cx)).icon(icons::IMAGE),
            MenuEntry::submenu("Tools", self.tools_menu_entries(cx)).icon(icons::TUNE),
            MenuEntry::submenu("Help", self.help_menu_entries()).icon(icons::HELP),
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
