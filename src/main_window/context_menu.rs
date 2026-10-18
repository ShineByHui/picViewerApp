use super::*;

impl MainWindow {
    pub fn preview_context_submenu(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.context_menu {
            menu.open_submenu = Some(index);
            cx.notify();
        }
    }

    pub fn open_context_menu_at(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        cx.global_mut::<AppState>().prefs.audit_recents();
        self.context_menu = Some(ContextMenuState {
            position,
            open_submenu: None,
        });
        cx.notify();
    }

    pub(super) fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        self.context_menu = None;
        cx.notify();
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
            separator: false,
            submenu: None,
            action: Some(action),
        }
    }

    pub(super) fn context_menu_entries(&self, cx: &Context<Self>) -> Vec<MenuEntry> {
        let state = app_state::state(cx);
        let shortcuts = &state.prefs.shortcuts;
        let sc = |key: &str| -> Option<SharedString> {
            shortcuts
                .get(key)
                .and_then(|values| values.first())
                .map(|value| shortcuts::readable_shortcut(value))
                .filter(|value| !value.is_empty())
                .map(SharedString::from)
        };
        let has_image = self.has_image();
        let has_folder = self
            .folder
            .as_ref()
            .map(|folder| !folder.is_empty())
            .unwrap_or(false);
        let has_animation = self
            .document
            .as_ref()
            .map(|document| document.is_animated())
            .unwrap_or(false);
        let platform = crate::platform::current();
        let fullscreen = cx.global::<AppState>().fullscreen;
        let mut style_shortcuts = shortcuts.clone();

        let recent_entries = if state.prefs.options.save_recents && !state.prefs.recents.is_empty()
        {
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
                let icon = platform
                    .file_icon_rgba(std::path::Path::new(&recent.path))
                    .and_then(|(width, height, rgba)| {
                        crate::image_document::render_image_from_rgba(width, height, rgba)
                    });
                entries.push(MenuEntry {
                    label: recent.name.clone().into(),
                    icon: icon.is_none().then_some(icons::IMAGE),
                    icon_image: icon,
                    shortcut: None,
                    enabled: true,
                    separator: false,
                    submenu: None,
                    action: Some(action),
                });
            }
            entries.push(MenuEntry::separator());
            entries.push(MenuEntry::action("Clear Menu", ClearRecents).icon(icons::DELETE));
            entries
        } else {
            vec![
                MenuEntry {
                    label: "Empty".into(),
                    icon: None,
                    icon_image: None,
                    shortcut: None,
                    enabled: false,
                    separator: false,
                    submenu: None,
                    action: None,
                },
                MenuEntry::separator(),
                MenuEntry::action("Clear Menu", ClearRecents).icon(icons::DELETE),
            ]
        };

        let mut open_with = Vec::new();
        if has_image {
            let apps = platform.list_open_with_apps(
                self.image_path
                    .as_deref()
                    .unwrap_or(std::path::Path::new("")),
                Some(8),
            );
            for (index, app) in apps.iter().take(8).enumerate() {
                let icon = platform
                    .app_icon_rgba(&app.path)
                    .and_then(|(width, height, rgba)| {
                        crate::image_document::render_image_from_rgba(width, height, rgba)
                    });
                open_with.push(Self::open_with_entry(index, &app.name, icon));
            }
            if !open_with.is_empty() {
                open_with.push(MenuEntry::separator());
            }
        }
        open_with.push(
            MenuEntry::action("Other...", OpenWithOther)
                .icon(icons::OPEN_IN_NEW)
                .enabled(has_image),
        );

        let view_entries = vec![
            MenuEntry::action("Zoom In", ZoomIn)
                .icon(icons::ZOOM_IN)
                .shortcut(sc("zoomin").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::action("Zoom Out", ZoomOut)
                .icon(icons::ZOOM_OUT)
                .shortcut(sc("zoomout").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::action("Reset Zoom", ResetZoom)
                .shortcut(sc("resetzoom").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::action("Original Size", OriginalSize)
                .shortcut(sc("originalsize").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::separator(),
            MenuEntry::action("Rotate Right", RotateRight)
                .icon(icons::ROTATE_RIGHT)
                .shortcut(sc("rotateright").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::action("Rotate Left", RotateLeft)
                .icon(icons::ROTATE_LEFT)
                .shortcut(sc("rotateleft").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::separator(),
            MenuEntry::action("Mirror", Mirror)
                .shortcut(sc("mirror").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::action("Flip", Flip)
                .shortcut(sc("flip").unwrap_or_default())
                .enabled(has_image),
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
        ];

        let tools_entries = vec![
            MenuEntry::action("Save Frame As...", SaveFrameAs)
                .icon(icons::SAVE)
                .shortcut(sc("saveframeas").unwrap_or_default())
                .enabled(has_animation),
            MenuEntry::action(
                if self.animation_paused {
                    "Resume"
                } else {
                    "Pause"
                },
                Pause,
            )
            .icon(icons::PAUSE)
            .shortcut(sc("pause").unwrap_or_default())
            .enabled(has_animation),
            MenuEntry::action("Next Frame", NextFrame)
                .shortcut(sc("nextframe").unwrap_or_default())
                .enabled(has_animation),
            MenuEntry::separator(),
            MenuEntry::action("Decrease Speed", DecreaseSpeed)
                .shortcut(sc("decreasespeed").unwrap_or_default())
                .enabled(has_animation),
            MenuEntry::action("Reset Speed", ResetSpeed)
                .shortcut(sc("resetspeed").unwrap_or_default())
                .enabled(has_animation),
            MenuEntry::action("Increase Speed", IncreaseSpeed)
                .shortcut(sc("increasespeed").unwrap_or_default())
                .enabled(has_animation),
            MenuEntry::separator(),
            MenuEntry::action(
                if self.slideshow_active {
                    "Stop Slideshow"
                } else {
                    "Start Slideshow"
                },
                ToggleSlideshow,
            )
            .icon(icons::PLAY)
            .enabled(has_image),
            MenuEntry::action("Settings...", Settings)
                .icon(icons::SETTINGS)
                .shortcut(sc("options").unwrap_or_default()),
        ];

        let help_entries = vec![
            MenuEntry::action("About picViewerApp", About).icon(icons::INFO),
            MenuEntry::action("Welcome", Welcome).icon(icons::HELP_OUTLINE),
        ];

        // Prevents an unused-assignment warning if the shortcut table changes.
        let _ = &mut style_shortcuts;

        let mut entries = vec![
            MenuEntry::action("Open...", Open)
                .icon(icons::FOLDER_OPEN)
                .shortcut(sc("open").unwrap_or_default()),
            MenuEntry::action("Open URL...", OpenUrl)
                .icon(icons::LINK)
                .shortcut(sc("openurl").unwrap_or_default()),
        ];
        if state.prefs.options.save_recents {
            entries.push(MenuEntry::submenu("Open Recent", recent_entries).icon(icons::HISTORY));
        }
        entries.extend([
            MenuEntry::submenu("Open With", open_with)
                .icon(icons::OPEN_IN_NEW)
                .enabled(has_image),
            MenuEntry::action(platform.show_in_file_manager_label(), OpenContainingFolder)
                .icon(icons::FOLDER_OPEN)
                .enabled(has_image),
            MenuEntry::action("Show File Info", ShowFileInfo)
                .icon(icons::INFO)
                .shortcut(sc("showfileinfo").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::separator(),
            MenuEntry::action("Rename...", Rename)
                .icon(icons::EDIT)
                .shortcut(sc("rename").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::action(platform.move_to_trash_label(), MoveToTrash)
                .icon(icons::DELETE)
                .shortcut(sc("delete").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::separator(),
            MenuEntry::action("Next File", NextFile)
                .icon(icons::NEXT)
                .shortcut(sc("nextfile").unwrap_or_default())
                .enabled(has_folder),
            MenuEntry::action("Previous File", PreviousFile)
                .icon(icons::PREV)
                .shortcut(sc("previousfile").unwrap_or_default())
                .enabled(has_folder),
            MenuEntry::separator(),
            MenuEntry::submenu("View", view_entries).icon(icons::IMAGE),
            MenuEntry::submenu("Tools", tools_entries).icon(icons::TUNE),
            MenuEntry::submenu("Help", help_entries).icon(icons::HELP),
        ]);
        entries
    }
}
