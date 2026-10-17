//! The image window. This stage reproduces qView's chrome and menu surface;
//! zooming, panning, navigation and file operations are left as `todo!`-style
//! stubs until the viewer core is ported.

use std::{path::PathBuf, rc::Rc};

use gpui_kit::{
    AnyElement, Context, FocusHandle, MouseButton, MouseDownEvent, ObjectFit, Pixels, Point,
    SharedString, Window, div, img, prelude::*, px, rgb,
};

use crate::{
    actions::*,
    app_state::{self, AppState},
    dialogs::info::FileInfo,
    shortcuts,
    theme::{Palette, icons},
    ui::menu::{self, MenuClose, MenuEntry, MenuHover, MenuSelect},
};

#[derive(Clone, Copy)]
struct ContextMenuState {
    position: Point<Pixels>,
    open_submenu: Option<usize>,
}

pub struct MainWindow {
    focus_handle: FocusHandle,
    context_menu: Option<ContextMenuState>,
    image_path: Option<PathBuf>,
    title_text: SharedString,
    image_width: u32,
    image_height: u32,
    image_size_bytes: u64,
    first_frame: bool,
    applied_dark_mode: Option<bool>,
}

impl MainWindow {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            context_menu: None,
            image_path: None,
            title_text: crate::theme::APP_NAME.into(),
            image_width: 0,
            image_height: 0,
            image_size_bytes: 0,
            first_frame: true,
            applied_dark_mode: None,
        }
    }

    pub fn with_image(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut window = Self::new(cx);
        window.set_image(path);
        cx.global_mut::<AppState>().has_image = true;
        cx.set_menus(crate::app_menu::build(cx));
        window
    }

    /// Lightweight display path used by the console argument and the UI
    /// snapshot harness. The real decoder/viewport lands with the viewer core.
    pub fn set_image(&mut self, path: PathBuf) {
        self.title_text = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(crate::theme::APP_NAME)
            .to_string()
            .into();
        if let Ok((width, height)) = image::image_dimensions(&path) {
            self.image_width = width;
            self.image_height = height;
        }
        if let Ok(metadata) = std::fs::metadata(&path) {
            self.image_size_bytes = metadata.len();
        }
        self.image_path = Some(path);
    }

    fn file_name(&self) -> String {
        self.image_path
            .as_ref()
            .and_then(|path| path.file_name())
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_string()
    }

    fn show_file_info(&mut self, cx: &mut Context<Self>) {
        let info = self
            .image_path
            .as_deref()
            .map(FileInfo::from_path)
            .unwrap_or_default();
        crate::windows::open_info_window(cx, info);
    }

    fn rename_file(&mut self, cx: &mut Context<Self>) {
        crate::windows::open_rename_window(cx, self.file_name());
    }

    fn open_with(&mut self, cx: &mut Context<Self>) {
        crate::windows::open_open_with_window(cx);
    }

    fn delete_file(&mut self, permanent: bool, cx: &mut Context<Self>) {
        crate::windows::open_delete_confirmation(cx, self.file_name(), permanent);
    }

    fn open_url_dialog(&mut self, cx: &mut Context<Self>) {
        crate::windows::open_open_url_window(cx);
    }

    pub fn has_image(&self) -> bool {
        self.image_path.is_some()
    }

    pub fn preview_context_submenu(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.context_menu {
            menu.open_submenu = Some(index);
            cx.notify();
        }
    }

    pub fn open_context_menu_at(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.context_menu = Some(ContextMenuState {
            position,
            open_submenu: None,
        });
        cx.notify();
    }

    fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        self.context_menu = None;
        cx.notify();
    }

    fn todo(&self, what: &'static str) {
        eprintln!("picViewerApp: `{what}` is part of the viewer core and will be implemented next.");
    }

    fn toggle_full_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fullscreen = !window.is_fullscreen();
        window.toggle_fullscreen();
        cx.global_mut::<AppState>().fullscreen = fullscreen;
        cx.set_menus(crate::app_menu::build(cx));
        cx.notify();
    }

    fn context_menu_entries(&self, cx: &Context<Self>) -> Vec<MenuEntry> {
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
                entries.push(MenuEntry {
                    label: recent.name.clone().into(),
                    icon: Some(icons::IMAGE),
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

        let open_with = vec![
            MenuEntry::action("Other...", OpenWithOther)
                .icon(icons::OPEN_IN_NEW)
                .enabled(has_image),
        ];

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
                .enabled(false),
            MenuEntry::action("Pause", Pause)
                .icon(icons::PAUSE)
                .shortcut(sc("pause").unwrap_or_default())
                .enabled(false),
            MenuEntry::action("Next Frame", NextFrame)
                .shortcut(sc("nextframe").unwrap_or_default())
                .enabled(false),
            MenuEntry::separator(),
            MenuEntry::action("Decrease Speed", DecreaseSpeed)
                .shortcut(sc("decreasespeed").unwrap_or_default())
                .enabled(false),
            MenuEntry::action("Reset Speed", ResetSpeed)
                .shortcut(sc("resetspeed").unwrap_or_default())
                .enabled(false),
            MenuEntry::action("Increase Speed", IncreaseSpeed)
                .shortcut(sc("increasespeed").unwrap_or_default())
                .enabled(false),
            MenuEntry::separator(),
            MenuEntry::action("Start Slideshow", ToggleSlideshow)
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

        vec![
            MenuEntry::action("Open...", Open)
                .icon(icons::FOLDER_OPEN)
                .shortcut(sc("open").unwrap_or_default()),
            MenuEntry::action("Open URL...", OpenUrl)
                .icon(icons::LINK)
                .shortcut(sc("openurl").unwrap_or_default()),
            MenuEntry::submenu("Open Recent", recent_entries).icon(icons::HISTORY),
            MenuEntry::submenu("Open With", open_with)
                .icon(icons::OPEN_IN_NEW)
                .enabled(has_image),
            MenuEntry::action("Show in Finder", OpenContainingFolder)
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
            MenuEntry::action("Move to Trash", MoveToTrash)
                .icon(icons::DELETE)
                .shortcut(sc("delete").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::separator(),
            MenuEntry::action("Next File", NextFile)
                .icon(icons::NEXT)
                .shortcut(sc("nextfile").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::action("Previous File", PreviousFile)
                .icon(icons::PREV)
                .shortcut(sc("previousfile").unwrap_or_default())
                .enabled(has_image),
            MenuEntry::separator(),
            MenuEntry::submenu("View", view_entries).icon(icons::IMAGE),
            MenuEntry::submenu("Tools", tools_entries).icon(icons::TUNE),
            MenuEntry::submenu("Help", help_entries).icon(icons::HELP),
        ]
    }

    fn window_title(&self, settings: &crate::settings::Settings) -> SharedString {
        if self.image_path.is_some() {
            let name = self.title_text.clone();
            match settings.titlebar_mode {
                0 => crate::theme::APP_NAME.into(),
                1 => name,
                2 => format!("1/1 - {name}").into(),
                3 => format!(
                    "1/1 - {name} - {}x{} - {} - {}",
                    self.image_width,
                    self.image_height,
                    crate::dialogs::info::format_bytes(self.image_size_bytes),
                    crate::theme::APP_NAME
                )
                .into(),
                _ => crate::theme::APP_NAME.into(),
            }
        } else {
            crate::theme::APP_NAME.into()
        }
    }

    fn attach_action_stubs(
        mut root: gpui_kit::Stateful<gpui_kit::Div>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        macro_rules! stub {
            ($action:ty, $name:literal) => {
                root = root.on_action(cx.listener(|this, _: &$action, _window, _cx| {
                    this.todo($name);
                }));
            };
        }
        stub!(ReloadFile, "reload file");
        stub!(OpenContainingFolder, "open containing folder");
        stub!(RestoreFromTrash, "restore from trash");
        stub!(Copy, "copy");
        stub!(Paste, "paste");
        stub!(ZoomIn, "zoom in");
        stub!(ZoomOut, "zoom out");
        stub!(ResetZoom, "reset zoom");
        stub!(OriginalSize, "original size");
        stub!(RotateRight, "rotate right");
        stub!(RotateLeft, "rotate left");
        stub!(Mirror, "mirror");
        stub!(Flip, "flip");
        stub!(FirstFile, "first file");
        stub!(PreviousFile, "previous file");
        stub!(NextFile, "next file");
        stub!(LastFile, "last file");
        stub!(RandomFile, "random file");
        stub!(SaveFrameAs, "save frame as");
        stub!(Pause, "pause");
        stub!(NextFrame, "next frame");
        stub!(DecreaseSpeed, "decrease speed");
        stub!(ResetSpeed, "reset speed");
        stub!(IncreaseSpeed, "increase speed");
        stub!(ToggleSlideshow, "toggle slideshow");
        stub!(Recent1, "open recent");
        stub!(Recent2, "open recent");
        stub!(Recent3, "open recent");
        stub!(Recent4, "open recent");
        stub!(Recent5, "open recent");
        stub!(Recent6, "open recent");
        stub!(Recent7, "open recent");
        stub!(Recent8, "open recent");
        stub!(Recent9, "open recent");
        stub!(Recent10, "open recent");

        root = root
            .on_action(cx.listener(|this, _: &ShowFileInfo, _window, cx| {
                this.show_file_info(cx);
            }))
            .on_action(cx.listener(|this, _: &Rename, _window, cx| {
                this.rename_file(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenUrl, _window, cx| {
                this.open_url_dialog(cx);
            }))
            .on_action(cx.listener(|this, _: &OpenWithOther, _window, cx| {
                this.open_with(cx);
            }))
            .on_action(cx.listener(|this, _: &MoveToTrash, _window, cx| {
                this.delete_file(false, cx);
            }))
            .on_action(cx.listener(|this, _: &DeletePermanently, _window, cx| {
                this.delete_file(true, cx);
            }));
        root
    }
}

impl gpui_kit::Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.first_frame {
            self.first_frame = false;
            #[cfg(target_os = "macos")]
            window.on_window_should_close(cx, |window, cx| {
                if crate::app_state::state(cx).settings().quit_on_last_window {
                    cx.quit();
                } else {
                    crate::ui::macos::hide_window(window);
                }
                false
            });
            window.focus(&self.focus_handle, cx);
        }

        let settings = app_state::state(cx).settings().clone();
        let palette = Palette::for_window(window);
        let background = settings.background_rgb();
        let foreground = if perceived_brightness(background) > 0.5 {
            0x000000
        } else {
            0xFFFFFF
        };
        if self.applied_dark_mode != Some(settings.force_dark_mode) {
            self.applied_dark_mode = Some(settings.force_dark_mode);
            crate::ui::macos::set_dark_appearance(window, settings.force_dark_mode);
        }
        let title = self.window_title(&settings);
        window.set_window_title(&title);
        let fullscreen = window.is_fullscreen();
        if cx.global::<AppState>().fullscreen != fullscreen {
            cx.global_mut::<AppState>().fullscreen = fullscreen;
        }

        let mut root = div()
            .id("main-window")
            .relative()
            .size_full()
            .bg(rgb(background))
            .text_color(rgb(foreground))
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    self_focus(window, this, cx);
                    if event.click_count == 2 {
                        this.toggle_full_screen(window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, _: &MouseDownEvent, _window, _cx| {
                    this.todo("reset zoom (middle click)");
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(gpui_kit::NavigationDirection::Back),
                cx.listener(|this, _: &MouseDownEvent, _window, _cx| {
                    this.todo("previous file (mouse back button)");
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(gpui_kit::NavigationDirection::Forward),
                cx.listener(|this, _: &MouseDownEvent, _window, _cx| {
                    this.todo("next file (mouse forward button)");
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    self_focus(window, this, cx);
                    this.open_context_menu_at(event.position, cx);
                }),
            )
            .on_key_down(
                cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.keystroke.key != "escape" {
                        return;
                    }
                    if this.context_menu.is_some() {
                        cx.stop_propagation();
                        this.close_context_menu(cx);
                    } else if window.is_fullscreen() {
                        cx.stop_propagation();
                        this.toggle_full_screen(window, cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleFullScreen, window, cx| {
                this.toggle_full_screen(window, cx);
            }));

        root = Self::attach_action_stubs(root, cx);

        let viewport = div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .when_some(self.image_path.clone(), |this, path| {
                this.child(
                    img(path)
                        .id("viewer-image")
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                )
            });

        let mut root = root.child(viewport);

        if fullscreen && settings.fullscreen_details {
            root = root.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .w_full()
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui_kit::rgba(0x00000099))
                    .text_size(px(13.))
                    .text_color(rgb(0xFFFFFF))
                    .child(title.clone()),
            );
        }

        let mut overlays: Vec<AnyElement> = Vec::new();
        if let Some(menu_state) = self.context_menu {
            let entries = self.context_menu_entries(cx);

            let close: MenuClose<Self> = Rc::new(|this, _window, cx| {
                this.close_context_menu(cx);
            });
            let hover: MenuHover<Self> = Rc::new(|this, index, _window, cx| {
                if let Some(menu) = &mut this.context_menu {
                    menu.open_submenu = index;
                }
                cx.notify();
            });
            let select: MenuSelect<Self> = Rc::new(|this, action, window, cx| {
                this.context_menu = None;
                window.dispatch_action(action, cx);
                cx.notify();
            });

            let close_for_backdrop = close.clone();
            overlays.push(menu::backdrop(cx, close_for_backdrop, 90));
            overlays.push(menu::context_menu(
                cx,
                entries,
                menu_state.position,
                menu_state.open_submenu,
                window.viewport_size().width,
                palette,
                hover,
                select,
                close,
            ));
        }

        root.children(overlays)
    }
}

fn self_focus(window: &mut Window, this: &MainWindow, cx: &mut Context<MainWindow>) {
    if !this.focus_handle.is_focused(window) {
        window.focus(&this.focus_handle, cx);
    }
}

fn perceived_brightness(color: u32) -> f32 {
    let r = ((color >> 16) & 0xFF) as f32;
    let g = ((color >> 8) & 0xFF) as f32;
    let b = (color & 0xFF) as f32;
    (r * 0.299 + g * 0.587 + b * 0.114) / 255.0
}
