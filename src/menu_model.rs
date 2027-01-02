//! Single declaration of the six shared menus (File / Edit / View / Go / Tools /
//! Help).
//!
//! The macOS native menu bar ([`crate::app_menu`]) and the self-drawn in-window
//! menus ([`crate::main_window::context_menu`]) both render this tree: item
//! order, labels, enablement, check state and icons live here once, and the two
//! renderers only translate the tree into `gpui_kit::Menu` / `MenuEntry` lists.
//! Surfaces that genuinely differ (macOS owns Quit/Settings in the app menu,
//! AppKit supplies its own full-screen and window list entries, the in-window
//! menus show icons and shortcut hints) branch on [`MenuSurface`] and `macos`
//! right here, so the difference is visible in one place instead of drifting
//! between two hand-maintained lists.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::{Action, RenderImage, SharedString};

use crate::action_scope::ActionClass;
use crate::app_state::CommandState;
use crate::frame_bridge::gpu;
use crate::platform;
use crate::settings::{RecentFile, RecentFolder};
use crate::theme::icons;

/// Top-level menus in menu-bar order; indices match [`build_menu`].
pub(crate) const TOP_LEVEL_MENUS: [&str; 6] = ["File", "Edit", "View", "Go", "Tools", "Help"];

/// Which menu renderer is asking for the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuSurface {
    /// macOS native application menu bar.
    Native,
    /// Self-drawn in-window menu bar and right-click submenus.
    Window,
}

/// How an in-window menu spells a keyboard shortcut. The native renderer
/// ignores this: AppKit derives key equivalents from the keymap itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShortcutHint {
    None,
    /// Key into the user's shortcut table, formatted by the renderer.
    Key(&'static str),
    /// Literal label for commands with a fixed single-key shortcut.
    Literal(&'static str),
}

macro_rules! define_menu_actions {
    ($($name:ident),* $(,)?) => {
        /// Action carried by a menu command. This is the one place that maps
        /// menu items to concrete `gpui_kit::Action` values.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum MenuAction {
            $($name),*
        }

        impl MenuAction {
            /// Boxed action for the self-drawn menus.
            pub(crate) fn boxed(self) -> Box<dyn Action> {
                match self {
                    $(Self::$name => Box::new(crate::actions::$name)),*
                }
            }

            /// Native menu item carrying this action.
            pub(crate) fn native(self, label: SharedString) -> gpui_kit::MenuItem {
                match self {
                    $(Self::$name => gpui_kit::MenuItem::action(label, crate::actions::$name)),*
                }
            }
        }
    };
}

define_menu_actions!(
    NewWindow,
    Open,
    OpenUrl,
    OpenWith0,
    OpenWith1,
    OpenWith2,
    OpenWith3,
    OpenWith4,
    OpenWith5,
    OpenWith6,
    OpenWith7,
    OpenWithOther,
    CloseWindow,
    CloseAll,
    Quit,
    ReloadFile,
    SaveImageAs,
    OpenContainingFolder,
    ShowFileInfo,
    RestoreFromTrash,
    Copy,
    Paste,
    Rename,
    MoveToTrash,
    DeletePermanently,
    ZoomIn,
    ZoomOut,
    ResetZoom,
    OriginalSize,
    Crop,
    RotateRight,
    RotateLeft,
    Mirror,
    Flip,
    ToggleAlwaysOnTop,
    ToggleSyncView,
    ToggleSidebar,
    ToggleQuickBar,
    ToggleGallery,
    ToggleCompare,
    ToggleCulling,
    ToggleLoupe,
    ToggleColorPicker,
    ToggleFullScreen,
    FindFile,
    FirstFile,
    PreviousFile,
    NextFile,
    LastFile,
    RandomFile,
    SaveFrameAs,
    Pause,
    NextFrame,
    DecreaseSpeed,
    ResetSpeed,
    IncreaseSpeed,
    ToggleSlideshow,
    Settings,
    About,
    Welcome,
    OpenLogFolder,
    OpenCrashReports,
    ClearRecents,
    Recent1,
    Recent2,
    Recent3,
    Recent4,
    Recent5,
    Recent6,
    Recent7,
    Recent8,
    Recent9,
    Recent10,
    RecentFolder1,
    RecentFolder2,
    RecentFolder3,
    RecentFolder4,
    RecentFolder5,
    RecentFolder6,
    RecentFolder7,
    RecentFolder8,
    RecentFolder9,
    RecentFolder10,
);

/// Everything the menu predicates read, snapshotted by the caller from either
/// the global `AppState` (native) or the live window (in-window).
pub(crate) struct MenuContext {
    pub(crate) surface: MenuSurface,
    pub(crate) macos: bool,
    pub(crate) commands: CommandState,
    pub(crate) sync_view: bool,
    pub(crate) sidebar_enabled: bool,
    pub(crate) quick_bar_enabled: bool,
    /// Only the in-window menus know whether the inspector is open.
    pub(crate) inspector_open: bool,
    pub(crate) save_recents: bool,
    pub(crate) recents: Vec<RecentFile>,
    pub(crate) recent_folders: Vec<RecentFolder>,
}

/// One top-level menu.
pub(crate) struct MenuDef {
    pub(crate) label: SharedString,
    pub(crate) items: Vec<MenuNode>,
}

/// One row of a menu tree.
pub(crate) enum MenuNode {
    Separator,
    Command(CommandNode),
    Submenu {
        label: SharedString,
        enabled: bool,
        icon: Option<&'static str>,
        items: Vec<MenuNode>,
    },
}

/// One actionable menu row.
pub(crate) struct CommandNode {
    /// `None` renders as an inert, disabled placeholder (`Empty` recents).
    pub(crate) action: Option<MenuAction>,
    pub(crate) label: SharedString,
    pub(crate) enabled: bool,
    pub(crate) checked: bool,
    /// Material glyph used by the in-window menus; ignored by the native menu.
    pub(crate) icon: Option<&'static str>,
    /// Real image icon (Open With / recents); takes priority over `icon`.
    pub(crate) icon_image: Option<Arc<RenderImage>>,
    pub(crate) shortcut: ShortcutHint,
}

impl CommandNode {
    pub(crate) fn new(action: MenuAction, label: impl Into<SharedString>) -> Self {
        Self {
            action: Some(action),
            label: label.into(),
            enabled: true,
            checked: false,
            icon: None,
            icon_image: None,
            shortcut: ShortcutHint::None,
        }
    }

    pub(crate) fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub(crate) fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub(crate) fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    pub(crate) fn key(mut self, key: &'static str) -> Self {
        self.shortcut = ShortcutHint::Key(key);
        self
    }

    pub(crate) fn literal(mut self, hint: &'static str) -> Self {
        self.shortcut = ShortcutHint::Literal(hint);
        self
    }

    /// Attach a real image icon; falls back to `glyph` when the platform
    /// returns none.
    pub(crate) fn image_icon(
        mut self,
        image: Option<Arc<RenderImage>>,
        glyph: &'static str,
    ) -> Self {
        if image.is_some() {
            self.icon_image = image;
            self.icon = None;
        } else {
            self.icon = Some(glyph);
        }
        self
    }

    pub(crate) fn node(self) -> MenuNode {
        MenuNode::Command(self)
    }
}

impl MenuNode {
    fn submenu(label: impl Into<SharedString>, items: Vec<MenuNode>) -> Self {
        Self::Submenu {
            label: label.into(),
            enabled: true,
            icon: None,
            items,
        }
    }

    fn enabled(mut self, enabled: bool) -> Self {
        if let Self::Submenu { enabled: value, .. } = &mut self {
            *value = enabled;
        }
        self
    }

    fn icon(mut self, glyph: &'static str) -> Self {
        if let Self::Submenu { icon, .. } = &mut self {
            *icon = Some(glyph);
        }
        self
    }
}

/// Rendered file/app icon images, keyed by path.
///
/// Menu entries are rebuilt on every menu open; without this cache each build
/// would create a fresh `RenderImage`, run the ICC conversion again and upload
/// another atlas tile. The map is bounded because recents change over time.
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

/// "Open Recent" submenu on its own, for the context menu root.
pub(crate) fn recent_submenu(context: &MenuContext) -> MenuNode {
    recent_menu(context)
}

/// "Recent Folders" submenu on its own, for the context menu root.
pub(crate) fn recent_folders_submenu(context: &MenuContext) -> MenuNode {
    recent_folders_menu(context)
}

/// "Open With" submenu on its own, for the context menu root.
pub(crate) fn open_with_submenu(context: &MenuContext, path_ops: bool) -> MenuNode {
    open_with_menu(context, path_ops)
}

/// Build every menu in bar order.
pub(crate) fn build(context: &MenuContext) -> Vec<MenuDef> {
    (0..TOP_LEVEL_MENUS.len())
        .filter_map(|index| build_menu(index, context))
        .collect()
}

/// Build one top-level menu by its index in [`TOP_LEVEL_MENUS`], without
/// building the others.
pub(crate) fn build_menu(index: usize, context: &MenuContext) -> Option<MenuDef> {
    let menu = match index {
        0 => file_menu(context),
        1 => edit_menu(context),
        2 => view_menu(context),
        3 => go_menu(context),
        4 => tools_menu(context),
        5 => help_menu(context),
        _ => return None,
    };
    Some(menu)
}

impl MenuSurface {
    fn is_native(self) -> bool {
        self == Self::Native
    }

    fn shows_icons(self) -> bool {
        self == Self::Window
    }
}

/// AppKit does not reliably grey out items through GPUI, so on macOS the
/// native Tools entries stay clickable and their actions show an
/// "unavailable" toast when they cannot run. Other surfaces keep the disabled
/// state.
fn tool_gate(context: &MenuContext, enabled: bool) -> bool {
    if context.macos && context.surface.is_native() {
        true
    } else {
        enabled
    }
}

/// Save Image As is the one viewer command the crop review stage offers.
fn save_as_allowed(context: &MenuContext) -> bool {
    let commands = &context.commands;
    if commands.crop_active {
        commands.has_image && !commands.dialog_active && commands.crop_review
    } else {
        commands.has_image && commands.action_allowed(ActionClass::Document)
    }
}

fn open_with_action(index: usize) -> MenuAction {
    match index {
        0 => MenuAction::OpenWith0,
        1 => MenuAction::OpenWith1,
        2 => MenuAction::OpenWith2,
        3 => MenuAction::OpenWith3,
        4 => MenuAction::OpenWith4,
        5 => MenuAction::OpenWith5,
        6 => MenuAction::OpenWith6,
        _ => MenuAction::OpenWith7,
    }
}

fn recent_action(index: usize) -> MenuAction {
    match index {
        0 => MenuAction::Recent1,
        1 => MenuAction::Recent2,
        2 => MenuAction::Recent3,
        3 => MenuAction::Recent4,
        4 => MenuAction::Recent5,
        5 => MenuAction::Recent6,
        6 => MenuAction::Recent7,
        7 => MenuAction::Recent8,
        8 => MenuAction::Recent9,
        _ => MenuAction::Recent10,
    }
}

fn recent_folder_action(index: usize) -> MenuAction {
    match index {
        0 => MenuAction::RecentFolder1,
        1 => MenuAction::RecentFolder2,
        2 => MenuAction::RecentFolder3,
        3 => MenuAction::RecentFolder4,
        4 => MenuAction::RecentFolder5,
        5 => MenuAction::RecentFolder6,
        6 => MenuAction::RecentFolder7,
        7 => MenuAction::RecentFolder8,
        8 => MenuAction::RecentFolder9,
        _ => MenuAction::RecentFolder10,
    }
}

fn empty_placeholder() -> MenuNode {
    MenuNode::Command(CommandNode {
        action: None,
        label: "Empty".into(),
        enabled: false,
        checked: false,
        icon: None,
        icon_image: None,
        shortcut: ShortcutHint::None,
    })
}

/// "Open Recent" contents: the stored list, or a disabled placeholder when
/// nothing has been opened yet.
fn recent_menu(context: &MenuContext) -> MenuNode {
    let mut items = Vec::new();
    if context.save_recents && !context.recents.is_empty() {
        let platform = platform::current();
        for (index, recent) in context.recents.iter().take(10).enumerate() {
            let mut item = CommandNode::new(recent_action(index), recent.name.clone());
            if context.surface.shows_icons() {
                let icon = cached_icon_image(Path::new(&recent.path), || {
                    platform.file_icon_rgba(Path::new(&recent.path))
                });
                item = item.image_icon(icon, icons::IMAGE);
            }
            items.push(item.node());
        }
    } else {
        items.push(empty_placeholder());
    }
    items.push(MenuNode::Separator);
    items.push(
        CommandNode::new(MenuAction::ClearRecents, "Clear Menu")
            .icon(icons::DELETE)
            .node(),
    );
    MenuNode::submenu("Open Recent", items).icon(icons::HISTORY)
}

/// Folders from the per-folder history; each entry reopens the last file seen
/// in that folder (the guide page's recent strip shows the same files).
fn recent_folders_menu(context: &MenuContext) -> MenuNode {
    let mut items = Vec::new();
    if context.save_recents {
        let platform = platform::current();
        for (index, folder) in context.recent_folders.iter().take(10).enumerate() {
            let mut item = CommandNode::new(recent_folder_action(index), folder.name.clone());
            if context.surface.shows_icons() {
                let icon = cached_icon_image(Path::new(&folder.folder), || {
                    platform.file_icon_rgba(Path::new(&folder.folder))
                });
                item = item.image_icon(icon, icons::FOLDER_OPEN);
            }
            items.push(item.node());
        }
    }
    if items.is_empty() {
        items.push(empty_placeholder());
    }
    items.push(MenuNode::Separator);
    items.push(
        CommandNode::new(MenuAction::ClearRecents, "Clear Menu")
            .icon(icons::DELETE)
            .node(),
    );
    MenuNode::submenu("Recent Folders", items).icon(icons::FOLDER_OPEN)
}

/// Applications registered for the current file, like qView's
/// `buildOpenWithMenu`.
fn open_with_menu(context: &MenuContext, path_ops: bool) -> MenuNode {
    let platform = platform::current();
    let with_icons = context.surface.shows_icons();
    let mut items = Vec::new();
    if let Some(path) = context.commands.active_image_path.as_deref() {
        let apps = platform.list_open_with_apps(path, Some(8));
        for (index, app) in apps.iter().take(8).enumerate() {
            let mut item = CommandNode::new(open_with_action(index), app.name.clone());
            if with_icons {
                let icon = cached_icon_image(&app.path, || platform.app_icon_rgba(&app.path));
                item = item.image_icon(icon, icons::OPEN_IN_NEW);
            }
            items.push(item.node());
        }
        if !items.is_empty() {
            items.push(MenuNode::Separator);
        }
    }
    let mut other = CommandNode::new(MenuAction::OpenWithOther, "Other...").enabled(path_ops);
    if with_icons {
        other = other.icon(icons::OPEN_IN_NEW);
    }
    items.push(other.node());
    let mut submenu = MenuNode::submenu("Open With", items).enabled(path_ops);
    if with_icons {
        submenu = submenu.icon(icons::OPEN_IN_NEW);
    }
    submenu
}

fn file_menu(context: &MenuContext) -> MenuDef {
    let commands = &context.commands;
    let document = commands.has_image && commands.action_allowed(ActionClass::Document);
    let path_ops = commands.has_file && commands.action_allowed(ActionClass::PathFile);
    let native = context.surface.is_native();
    let macos = context.macos;
    let platform = platform::current();

    let mut items = Vec::new();
    if !native || macos {
        items.push(
            CommandNode::new(MenuAction::NewWindow, "New Window")
                .key("newwindow")
                .node(),
        );
    }
    items.push(
        CommandNode::new(MenuAction::Open, "Open...")
            .icon(icons::FOLDER_OPEN)
            .key("open")
            .node(),
    );
    items.push(
        CommandNode::new(MenuAction::OpenUrl, "Open URL...")
            .icon(icons::LINK)
            .key("openurl")
            .node(),
    );
    if context.save_recents {
        items.push(recent_menu(context));
        items.push(recent_folders_menu(context));
    }
    items.push(
        CommandNode::new(MenuAction::ReloadFile, "Reload File")
            .key("reloadfile")
            .enabled(document)
            .node(),
    );
    if native {
        items.push(
            CommandNode::new(MenuAction::SaveImageAs, "Save Image As...")
                .icon(icons::SAVE)
                .enabled(save_as_allowed(context))
                .node(),
        );
        items.push(MenuNode::Separator);
        if macos {
            items.push(
                CommandNode::new(MenuAction::CloseWindow, "Close Window")
                    .key("closewindow")
                    .node(),
            );
            items.push(CommandNode::new(MenuAction::CloseAll, "Close All").node());
            items.push(MenuNode::Separator);
        }
    } else {
        items.push(
            CommandNode::new(MenuAction::CloseWindow, "Close Window")
                .key("closewindow")
                .node(),
        );
        items.push(MenuNode::Separator);
    }
    items.push(open_with_menu(context, path_ops));
    items.push(
        CommandNode::new(
            MenuAction::OpenContainingFolder,
            platform.show_in_file_manager_label(),
        )
        .icon(icons::FOLDER_OPEN)
        .enabled(path_ops)
        .node(),
    );
    items.push(
        CommandNode::new(MenuAction::ShowFileInfo, "Show File Info")
            .icon(icons::INFO)
            .key("showfileinfo")
            .checked(context.inspector_open)
            .enabled(document)
            .node(),
    );
    if !native || !macos {
        items.push(MenuNode::Separator);
        items.push(
            CommandNode::new(MenuAction::Quit, "Quit")
                .key("quit")
                .node(),
        );
    }
    MenuDef {
        label: "File".into(),
        items,
    }
}

/// qView's Edit menu: undo/redo the last trash operation plus clipboard and
/// file mutations.
fn edit_menu(context: &MenuContext) -> MenuDef {
    let commands = &context.commands;
    let document = commands.has_image && commands.action_allowed(ActionClass::Document);
    let path_ops = commands.has_file && commands.action_allowed(ActionClass::PathFile);
    let history = commands.has_undo && commands.action_allowed(ActionClass::TrashHistory);
    let platform = platform::current();

    MenuDef {
        label: "Edit".into(),
        items: vec![
            CommandNode::new(MenuAction::RestoreFromTrash, platform.restore_label())
                .icon(icons::UNDO)
                .key("undo")
                .enabled(history)
                .node(),
            MenuNode::Separator,
            CommandNode::new(MenuAction::Copy, "Copy")
                .icon(icons::CONTENT_COPY)
                .key("copy")
                .enabled(document)
                .node(),
            CommandNode::new(MenuAction::Paste, "Paste")
                .icon(icons::CONTENT_PASTE)
                .key("paste")
                .enabled(commands.action_allowed(ActionClass::Global))
                .node(),
            CommandNode::new(MenuAction::Rename, "Rename...")
                .icon(icons::EDIT)
                .key("rename")
                .enabled(path_ops)
                .node(),
            MenuNode::Separator,
            CommandNode::new(MenuAction::MoveToTrash, platform.move_to_trash_label())
                .icon(icons::DELETE)
                .key("delete")
                .enabled(path_ops)
                .node(),
            CommandNode::new(MenuAction::DeletePermanently, "Delete Permanently")
                .key("deletepermanent")
                .enabled(path_ops)
                .node(),
        ],
    }
}

/// qView's View menu.
fn view_menu(context: &MenuContext) -> MenuDef {
    let commands = &context.commands;
    let blocked = commands.blocked();
    // Zoom stays available in culling (inspect at 100%); everything that
    // edits the document needs the plain viewer / compare panes.
    let zoom = commands.has_image && commands.action_allowed(ActionClass::Zoom);
    let document = commands.has_image && commands.action_allowed(ActionClass::Document);
    let gallery_active = commands.gallery_active;
    let compare_active = commands.compare_active;
    let culling_active = commands.culling_active;
    let loupe_active = commands.loupe_active;
    let picker_active = commands.picker_active;
    let fullscreen = commands.fullscreen;

    let mut items = vec![
        CommandNode::new(MenuAction::ZoomIn, "Zoom In")
            .icon(icons::ZOOM_IN)
            .key("zoomin")
            .enabled(zoom)
            .node(),
        CommandNode::new(MenuAction::ZoomOut, "Zoom Out")
            .icon(icons::ZOOM_OUT)
            .key("zoomout")
            .enabled(zoom)
            .node(),
        CommandNode::new(MenuAction::ResetZoom, "Reset Zoom")
            .key("resetzoom")
            .enabled(zoom)
            .node(),
        CommandNode::new(MenuAction::OriginalSize, "Original Size")
            .key("originalsize")
            .enabled(zoom)
            .node(),
        MenuNode::Separator,
        CommandNode::new(MenuAction::Crop, "Crop")
            .key("crop")
            .enabled(document)
            .node(),
        CommandNode::new(MenuAction::RotateRight, "Rotate Right")
            .icon(icons::ROTATE_RIGHT)
            .key("rotateright")
            .enabled(document)
            .node(),
        CommandNode::new(MenuAction::RotateLeft, "Rotate Left")
            .icon(icons::ROTATE_LEFT)
            .key("rotateleft")
            .enabled(document)
            .node(),
        MenuNode::Separator,
        CommandNode::new(MenuAction::Mirror, "Mirror")
            .key("mirror")
            .enabled(document)
            .node(),
        CommandNode::new(MenuAction::Flip, "Flip")
            .key("flip")
            .enabled(document)
            .node(),
        MenuNode::Separator,
        CommandNode::new(MenuAction::ToggleAlwaysOnTop, "Always on Top")
            .icon(icons::PUSH_PIN)
            .checked(commands.always_on_top)
            .node(),
        CommandNode::new(MenuAction::ToggleSyncView, "Sync View")
            .icon(icons::SYNC)
            .checked(context.sync_view)
            .node(),
        CommandNode::new(MenuAction::ToggleSidebar, "Sidebar")
            .icon(icons::VIEW_SIDEBAR)
            .checked(context.sidebar_enabled)
            .node(),
        CommandNode::new(MenuAction::ToggleQuickBar, "Quick Action Bar")
            .icon(icons::DOCK)
            .checked(context.quick_bar_enabled)
            .node(),
        CommandNode::new(MenuAction::ToggleGallery, "Gallery")
            .icon(icons::GRID_VIEW)
            .checked(gallery_active)
            .enabled((commands.has_folder || commands.has_file) && !blocked && !culling_active)
            .node(),
        CommandNode::new(MenuAction::ToggleCompare, "Compare")
            .icon(icons::COMPARE)
            .checked(compare_active)
            .enabled(commands.compare_available && !blocked && !culling_active)
            .node(),
        CommandNode::new(MenuAction::ToggleCulling, "Culling")
            .icon(icons::RULE)
            .literal("S")
            .checked(culling_active)
            .enabled(commands.culling_available && !blocked)
            .node(),
        CommandNode::new(MenuAction::ToggleLoupe, "Loupe")
            .icon(icons::SEARCH)
            .literal("L")
            .checked(loupe_active)
            .enabled(
                commands.has_image
                    && !blocked
                    && !gallery_active
                    && !compare_active
                    && !culling_active,
            )
            .node(),
        CommandNode::new(MenuAction::ToggleColorPicker, "Color Picker")
            .icon(icons::COLORIZE)
            .literal("E")
            .checked(picker_active)
            .enabled(
                commands.has_image
                    && !blocked
                    && !gallery_active
                    && !compare_active
                    && !culling_active,
            )
            .node(),
        MenuNode::Separator,
    ];
    // AppKit appends the standard Enter/Exit Full Screen item to the View
    // menu itself; adding our own would duplicate it.
    if !(context.surface.is_native() && context.macos) {
        items.push(
            CommandNode::new(
                MenuAction::ToggleFullScreen,
                if fullscreen {
                    "Exit Full Screen"
                } else {
                    "Enter Full Screen"
                },
            )
            .icon(if fullscreen {
                icons::FULLSCREEN_EXIT
            } else {
                icons::FULLSCREEN
            })
            .node(),
        );
    }
    MenuDef {
        label: "View".into(),
        items,
    }
}

/// qView's Go menu.
fn go_menu(context: &MenuContext) -> MenuDef {
    let commands = &context.commands;
    // Finding a file is a folder-wide lookup (allowed in the grid and culling
    // too); walking to first/previous/next/last/random is the viewer's own
    // navigation and belongs to the plain viewer.
    let find = commands.has_folder && commands.action_allowed(ActionClass::Global);
    let nav = commands.has_folder && commands.action_allowed(ActionClass::Navigation);

    MenuDef {
        label: "Go".into(),
        items: vec![
            CommandNode::new(MenuAction::FindFile, "Find File")
                .icon(icons::SEARCH)
                .key("find")
                .enabled(find)
                .node(),
            CommandNode::new(MenuAction::FirstFile, "First File")
                .icon(icons::FIRST)
                .key("firstfile")
                .enabled(nav)
                .node(),
            CommandNode::new(MenuAction::PreviousFile, "Previous File")
                .icon(icons::PREV)
                .key("previousfile")
                .enabled(nav)
                .node(),
            CommandNode::new(MenuAction::NextFile, "Next File")
                .icon(icons::NEXT)
                .key("nextfile")
                .enabled(nav)
                .node(),
            CommandNode::new(MenuAction::LastFile, "Last File")
                .icon(icons::LAST)
                .key("lastfile")
                .enabled(nav)
                .node(),
            CommandNode::new(MenuAction::RandomFile, "Random File")
                .icon(icons::SHUFFLE)
                .key("randomfile")
                .enabled(nav)
                .node(),
        ],
    }
}

/// qView's Tools menu: animation playback, slideshow and Settings.
fn tools_menu(context: &MenuContext) -> MenuDef {
    let commands = &context.commands;
    // Slideshow advances through the folder, so it follows the viewer
    // navigation scope (blocked in the grid and in culling).
    let folder = commands.has_folder && commands.action_allowed(ActionClass::Navigation);
    let animation = commands.has_animation && commands.action_allowed(ActionClass::Document);
    let animation_gate = tool_gate(context, animation);
    let slideshow_gate = tool_gate(context, folder);
    let paused = commands.animation_paused;
    let slideshow_active = commands.active_slideshow;

    let mut items = Vec::new();
    if context.surface.shows_icons() {
        // The in-window menus keep Save Image As in Tools; the native menu
        // offers it in File.
        items.push(
            CommandNode::new(MenuAction::SaveImageAs, "Save Image As...")
                .icon(icons::SAVE)
                .enabled(save_as_allowed(context))
                .node(),
        );
    }
    items.push(
        CommandNode::new(MenuAction::SaveFrameAs, "Save Frame As...")
            .icon(icons::SAVE)
            .key("saveframeas")
            .enabled(animation_gate)
            .node(),
    );
    items.push(
        CommandNode::new(MenuAction::Pause, if paused { "Resume" } else { "Pause" })
            .icon(if paused { icons::PLAY } else { icons::PAUSE })
            .key("pause")
            .enabled(animation_gate)
            .node(),
    );
    items.push(
        CommandNode::new(MenuAction::NextFrame, "Next Frame")
            .key("nextframe")
            .enabled(animation_gate)
            .node(),
    );
    items.push(MenuNode::Separator);
    items.push(
        CommandNode::new(MenuAction::DecreaseSpeed, "Decrease Speed")
            .key("decreasespeed")
            .enabled(animation_gate)
            .node(),
    );
    items.push(
        CommandNode::new(MenuAction::ResetSpeed, "Reset Speed")
            .key("resetspeed")
            .enabled(animation_gate)
            .node(),
    );
    items.push(
        CommandNode::new(MenuAction::IncreaseSpeed, "Increase Speed")
            .key("increasespeed")
            .enabled(animation_gate)
            .node(),
    );
    items.push(MenuNode::Separator);
    items.push(
        CommandNode::new(
            MenuAction::ToggleSlideshow,
            if slideshow_active {
                "Stop Slideshow"
            } else {
                "Start Slideshow"
            },
        )
        .icon(icons::PLAY)
        .enabled(slideshow_gate)
        .node(),
    );
    // macOS keeps Settings in the application menu.
    if context.surface.shows_icons() || !context.macos {
        items.push(
            CommandNode::new(MenuAction::Settings, "Settings...")
                .icon(icons::SETTINGS)
                .key("options")
                .node(),
        );
    }
    MenuDef {
        label: "Tools".into(),
        items,
    }
}

/// qView's Help menu.
fn help_menu(context: &MenuContext) -> MenuDef {
    let mut items = Vec::new();
    if !(context.surface.is_native() && context.macos) {
        items.push(
            CommandNode::new(MenuAction::About, "About")
                .icon(icons::INFO)
                .node(),
        );
    }
    items.push(
        CommandNode::new(MenuAction::Welcome, "Welcome")
            .icon(icons::HELP_OUTLINE)
            .node(),
    );
    items.push(
        CommandNode::new(MenuAction::OpenLogFolder, "Open Log Folder")
            .icon(icons::FOLDER_OPEN)
            .node(),
    );
    items.push(
        CommandNode::new(MenuAction::OpenCrashReports, "Open Crash Reports")
            .icon(icons::FOLDER_OPEN)
            .node(),
    );
    MenuDef {
        label: "Help".into(),
        items,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(surface: MenuSurface, macos: bool) -> MenuContext {
        MenuContext {
            surface,
            macos,
            commands: CommandState::default(),
            sync_view: false,
            sidebar_enabled: false,
            quick_bar_enabled: false,
            inspector_open: false,
            save_recents: false,
            recents: Vec::new(),
            recent_folders: Vec::new(),
        }
    }

    fn labels(items: &[MenuNode]) -> Vec<String> {
        items
            .iter()
            .filter_map(|node| match node {
                MenuNode::Command(command) => Some(command.label.to_string()),
                MenuNode::Submenu { label, .. } => Some(label.to_string()),
                MenuNode::Separator => None,
            })
            .collect()
    }

    fn command<'a>(nodes: &'a [MenuNode], label: &str) -> &'a CommandNode {
        fn find<'a>(nodes: &'a [MenuNode], label: &str) -> Option<&'a CommandNode> {
            for node in nodes {
                match node {
                    MenuNode::Command(command) if command.label.to_string() == label => {
                        return Some(command);
                    }
                    MenuNode::Submenu { items, .. } => {
                        if let Some(found) = find(items, label) {
                            return Some(found);
                        }
                    }
                    _ => {}
                }
            }
            None
        }
        find(nodes, label).unwrap_or_else(|| panic!("no {label} command"))
    }

    #[test]
    fn menus_stay_in_bar_order() {
        let menus = build(&context(MenuSurface::Native, false));
        assert_eq!(menus.len(), TOP_LEVEL_MENUS.len());
        for (menu, label) in menus.iter().zip(TOP_LEVEL_MENUS) {
            assert_eq!(menu.label.to_string(), label);
        }
    }

    #[test]
    fn file_menu_keeps_platform_and_surface_specific_items() {
        let native_mac = build_menu(0, &context(MenuSurface::Native, true)).unwrap();
        let labels_mac = labels(&native_mac.items);
        assert!(labels_mac.contains(&"New Window".to_string()));
        assert!(labels_mac.contains(&"Close All".to_string()));
        assert!(labels_mac.contains(&"Save Image As...".to_string()));
        assert!(!labels_mac.contains(&"Quit".to_string()));

        // Non-macOS native gets Quit in File and relies on the app menu for
        // Settings; in-window Windows/Linux menus show both New Window and
        // Close Window.
        let native_other = build_menu(0, &context(MenuSurface::Native, false)).unwrap();
        let labels_other = labels(&native_other.items);
        assert!(!labels_other.contains(&"New Window".to_string()));
        assert!(!labels_other.contains(&"Close Window".to_string()));
        assert!(labels_other.contains(&"Quit".to_string()));

        let window = build_menu(0, &context(MenuSurface::Window, false)).unwrap();
        let labels_window = labels(&window.items);
        assert!(labels_window.contains(&"New Window".to_string()));
        assert!(labels_window.contains(&"Close Window".to_string()));
        assert!(labels_window.contains(&"Quit".to_string()));
        assert!(!labels_window.contains(&"Save Image As...".to_string()));
    }

    #[test]
    fn enablement_comes_from_the_command_snapshot() {
        let mut ctx = context(MenuSurface::Window, false);
        ctx.commands.has_image = true;
        ctx.commands.has_file = true;
        ctx.commands.has_folder = true;
        ctx.commands.culling_available = true;

        let viewer = build_menu(2, &ctx).unwrap();
        assert!(command(&viewer.items, "Crop").enabled);
        assert!(command(&viewer.items, "Zoom In").enabled);
        assert!(command(&viewer.items, "Culling").enabled);

        // Culling blocks document commands but keeps zoom, and the gallery and
        // loupe cannot stay on while review is up.
        ctx.commands.culling_active = true;
        let culling = build_menu(2, &ctx).unwrap();
        assert!(!command(&culling.items, "Crop").enabled);
        assert!(command(&culling.items, "Zoom In").enabled);
        assert!(!command(&culling.items, "Gallery").enabled);
        assert!(!command(&culling.items, "Loupe").enabled);
        assert!(!command(&culling.items, "Color Picker").enabled);
        assert!(command(&culling.items, "Culling").checked);

        // The color picker is its own viewer-only toggle, independent of the
        // loupe's checked state.
        let mut viewer = context(MenuSurface::Window, false);
        viewer.commands.has_image = true;
        viewer.commands.picker_active = true;
        let menu = build_menu(2, &viewer).unwrap();
        assert!(command(&menu.items, "Color Picker").enabled);
        assert!(command(&menu.items, "Color Picker").checked);
        assert!(!command(&menu.items, "Loupe").checked);
    }
}
