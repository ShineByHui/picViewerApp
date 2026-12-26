//! Renders every picViewerApp screen headlessly and writes PNGs into
//! `target/screenshots` (gitignored, for local inspection only). Run with:
//!
//! ```sh
//! cargo run --offline --example snapshot --features snapshot
//! ```

use std::path::PathBuf;

use gpui_kit::{AppContext, Context, Window, point, px};

use picviewer::{
    dialogs::{
        about::AboutDialog, crop::CropWindow, export::ExportDialog, message::MessageDialog,
        open_with::OpenWithDialog, options::OptionsDialog, progress::ProgressDialog,
        prompt::PromptDialog, welcome::WelcomeDialog,
    },
    image_document::ImageDocument,
    main_window::MainWindow,
    platform::OpenWithApp,
    snapshot,
};

fn main() {
    picviewer::i18n::init("zh_Hans");
    // Headless captures have no tagged CAMetalLayer; keep the decoded colors in
    // sRGB so the PNGs match what the untagged renderer writes.
    picviewer::image_document::use_srgb_working_space();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // Screenshots are throwaway visual checks; keep them inside `target/`
    // instead of committing binary documentation into the repository.
    let shots = manifest.join("target/screenshots");
    std::fs::create_dir_all(&shots).expect("create screenshots directory");
    let demo = manifest.join("docs/demo.jpg");

    let mut cx = snapshot::context();

    // `--check` renders every screen and fails on a blank/missing frame. This is
    // the mode CI runs; without it the PNGs are written for manual inspection.
    let check = std::env::args().any(|arg| arg == "--check");
    let shoot = |cx: &mut snapshot::HeadlessContext, handle, name: &str, logical: (f32, f32)| {
        if !check {
            snapshot::capture(cx, handle, &shots.join(name).to_string_lossy());
            return;
        }
        let image = snapshot::screenshot(cx, handle);
        let colors = image
            .pixels()
            .map(|pixel| pixel.0)
            .collect::<std::collections::HashSet<_>>()
            .len();
        assert!(image.width() > 0 && image.height() > 0, "{name} is empty");
        assert!(colors > 8, "{name} rendered blank ({colors} colours)");

        // A layout regression usually changes the capture size first. Compare
        // against the window's logical size and its actual scale factor instead
        // of hard-coding Retina pixels.
        let scale = cx
            .update_window(handle, |_, window, _| window.scale_factor())
            .expect("window scale factor");
        let expected_width = logical.0 * scale;
        let expected_height = logical.1 * scale;
        assert!(
            (image.width() as f32 - expected_width).abs() <= 1.0,
            "{name} width {} != {expected_width}",
            image.width()
        );
        assert!(
            (image.height() as f32 - expected_height).abs() <= 1.0,
            "{name} height {} != {expected_height}",
            image.height()
        );
        println!(
            "ok {name} ({}x{}, {colors} colours)",
            image.width(),
            image.height()
        );
    };
    // Every screen is captured twice: as opened (the test platform's windows
    // are always light), then with the dark palette forced for the dark-theme
    // walkthrough.
    let save = |cx: &mut snapshot::HeadlessContext, handle, name: &str, logical: (f32, f32)| {
        picviewer::theme::set_dark_appearance_override(false);
        shoot(cx, handle, name, logical);
        picviewer::theme::set_dark_appearance_override(true);
        shoot(cx, handle, &name.replace(".png", "-dark.png"), logical);
        picviewer::theme::set_dark_appearance_override(false);
    };

    // Main window, context menu and submenu. The idle main window sits in the
    // fixed-size guide mode, so open it at the guide's designed size directly.
    let (main_handle, main_view) =
        snapshot::open(&mut cx, 544., 460., |_, cx| cx.new(MainWindow::new));
    save(&mut cx, main_handle, "main-empty.png", (544., 460.));
    snapshot::update(
        &mut cx,
        main_handle,
        main_view.clone(),
        |this: &mut MainWindow, window: &mut Window, cx: &mut Context<MainWindow>| {
            window.resize(gpui_kit::size(px(953.), px(685.)));
            this.open_context_menu_at(point(px(560.), px(90.)), cx);
        },
    );
    save(&mut cx, main_handle, "main-context-menu.png", (953., 685.));

    let (photo_handle, photo_view) = snapshot::open(&mut cx, 953., 685., {
        let demo = demo.clone();
        move |_, cx| {
            cx.new(move |cx| {
                let mut window = MainWindow::new(cx);
                window.suppress_recents_recording();
                window.set_image(demo, cx);
                window.suppress_window_resize();
                window
            })
        }
    });
    snapshot::render(&mut cx, photo_handle);
    snapshot::update(
        &mut cx,
        photo_handle,
        photo_view.clone(),
        |this: &mut MainWindow, _window: &mut Window, cx: &mut Context<MainWindow>| {
            this.open_context_menu_at(point(px(560.), px(120.)), cx);
            this.preview_context_submenu(13, cx);
        },
    );
    save(
        &mut cx,
        photo_handle,
        "main-context-submenu.png",
        (953., 685.),
    );

    snapshot::update(
        &mut cx,
        photo_handle,
        photo_view.clone(),
        |this: &mut MainWindow, window: &mut Window, cx: &mut Context<MainWindow>| {
            this.preview_zoom(2.0, window, cx);
        },
    );
    save(&mut cx, photo_handle, "main-zoomed.png", (953., 685.));

    snapshot::update(
        &mut cx,
        photo_handle,
        photo_view.clone(),
        |this: &mut MainWindow, _window: &mut Window, cx: &mut Context<MainWindow>| {
            this.preview_inspector(cx);
        },
    );
    save(&mut cx, photo_handle, "main-inspector.png", (953., 685.));

    // The crop editor opens in its own window, like Picview's.
    let crop_document = ImageDocument::load(&demo).expect("demo image");
    let (crop_width, crop_height) = picviewer::dialogs::crop::crop_window_size(&crop_document);
    let (crop_handle, crop_view) = snapshot::open(&mut cx, crop_width, crop_height, {
        let main = photo_view.downgrade();
        move |_, cx| {
            cx.new(move |cx| {
                CropWindow::new(
                    main,
                    crop_document,
                    0,
                    picviewer::image_document::ImageOrientation::default(),
                    1.0,
                    cx,
                )
            })
        }
    });
    save(&mut cx, crop_handle, "crop.png", (crop_width, crop_height));

    snapshot::update(
        &mut cx,
        crop_handle,
        crop_view,
        |this: &mut CropWindow, _window: &mut Window, cx: &mut Context<CropWindow>| {
            this.preview_review(cx);
        },
    );
    save(
        &mut cx,
        crop_handle,
        "crop-review.png",
        (crop_width, crop_height),
    );

    // Settings, one capture per category plus both sheets.
    let (options_handle, options_view) =
        snapshot::open(&mut cx, 680., 640., |_, cx| cx.new(OptionsDialog::new));
    for (tab, name) in [
        (0, "settings-window.png"),
        (1, "settings-image.png"),
        (2, "settings-misc.png"),
        (3, "settings-shortcuts.png"),
    ] {
        snapshot::update(
            &mut cx,
            options_handle,
            options_view.clone(),
            move |this: &mut OptionsDialog,
                  _window: &mut Window,
                  cx: &mut Context<OptionsDialog>| {
                this.preview_tab(tab, cx);
            },
        );
        save(&mut cx, options_handle, name, (680., 640.));
    }
    // Second pass with a handful of modified options: exercises the per-row
    // restore buttons without mixing them into the clean sheets above.
    snapshot::update(
        &mut cx,
        options_handle,
        options_view.clone(),
        |this: &mut OptionsDialog, _window: &mut Window, cx: &mut Context<OptionsDialog>| {
            this.preview_mark_modified(cx);
        },
    );
    for (tab, name) in [
        (0, "settings-modified-window.png"),
        (1, "settings-modified-image.png"),
        (2, "settings-modified-misc.png"),
        (3, "settings-modified-shortcuts.png"),
    ] {
        snapshot::update(
            &mut cx,
            options_handle,
            options_view.clone(),
            move |this: &mut OptionsDialog,
                  _window: &mut Window,
                  cx: &mut Context<OptionsDialog>| {
                this.preview_tab(tab, cx);
            },
        );
        save(&mut cx, options_handle, name, (680., 640.));
    }
    // Open combo popups, so a regression in the popup's anchoring below its
    // control shows up in the captures. The language list doubles as a check
    // that a long popup still scrolls instead of running past the window.
    snapshot::update(
        &mut cx,
        options_handle,
        options_view.clone(),
        |this: &mut OptionsDialog, _window: &mut Window, cx: &mut Context<OptionsDialog>| {
            this.preview_tab(1, cx);
            this.preview_open_select("scroll-zoom", cx);
        },
    );
    save(
        &mut cx,
        options_handle,
        "settings-combo-open.png",
        (680., 640.),
    );
    snapshot::update(
        &mut cx,
        options_handle,
        options_view.clone(),
        |this: &mut OptionsDialog, _window: &mut Window, cx: &mut Context<OptionsDialog>| {
            this.preview_tab(2, cx);
            this.preview_open_select("language", cx);
        },
    );
    save(
        &mut cx,
        options_handle,
        "settings-combo-language.png",
        (680., 640.),
    );

    snapshot::update(
        &mut cx,
        options_handle,
        options_view.clone(),
        |this: &mut OptionsDialog, window: &mut Window, cx: &mut Context<OptionsDialog>| {
            this.preview_shortcut_editor(window, cx);
        },
    );
    save(
        &mut cx,
        options_handle,
        "settings-shortcut-editor.png",
        (680., 640.),
    );

    snapshot::update(
        &mut cx,
        options_handle,
        options_view,
        |this: &mut OptionsDialog, _window: &mut Window, cx: &mut Context<OptionsDialog>| {
            this.preview_color_editor(cx);
        },
    );
    save(&mut cx, options_handle, "settings-color.png", (680., 640.));

    // Export options dialog.
    let document = ImageDocument::load(&demo).expect("demo image");
    let export_source = demo.clone();
    let (export_handle, export_view) =
        snapshot::open(&mut cx, 400., 260., |_, cx| cx.new(ExportDialog::new));
    snapshot::update(
        &mut cx,
        export_handle,
        export_view,
        move |this: &mut ExportDialog, _window: &mut Window, cx: &mut Context<ExportDialog>| {
            this.reset(
                document,
                Some(export_source.clone()),
                0,
                picviewer::windows::SourceReplay::default(),
                None,
                None,
                cx,
            );
        },
    );
    save(&mut cx, export_handle, "export.png", (400., 260.));

    // Dark welcome/about screens.
    let (welcome_handle, _) =
        snapshot::open(&mut cx, 432., 360., |_, cx| cx.new(WelcomeDialog::new));
    save(&mut cx, welcome_handle, "welcome.png", (432., 360.));

    let (about_handle, _) = snapshot::open(&mut cx, 380., 370., |_, cx| cx.new(AboutDialog::new));
    save(&mut cx, about_handle, "about.png", (380., 370.));

    // Download progress window (Open URL).
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (progress_handle, progress_view) = snapshot::open(&mut cx, 440., 168., move |_, cx| {
        cx.new(move |cx| ProgressDialog::new("Downloading image...", cancelled.clone(), 0, cx))
    });
    snapshot::update(
        &mut cx,
        progress_handle,
        progress_view,
        |this: &mut ProgressDialog, _window: &mut Window, cx: &mut Context<ProgressDialog>| {
            this.set_progress(0, 1_500_000, Some(4_000_000), cx);
        },
    );
    save(&mut cx, progress_handle, "open-url.png", (440., 168.));

    // Input and confirmation sheets.
    let (rename_handle, _) = snapshot::open(&mut cx, 380., 140., |_, cx| {
        cx.new(|cx| {
            PromptDialog::rename(
                PathBuf::from("/tmp/sunset.jpg"),
                "sunset.jpg".to_string(),
                cx,
            )
        })
    });
    save(&mut cx, rename_handle, "rename.png", (380., 140.));

    let (delete_handle, _) = snapshot::open(&mut cx, 430., 162., |_, cx| {
        cx.new(|cx| {
            MessageDialog::new(
                picviewer::i18n::tf(
                    "Are you sure you want to move {} to the {}?",
                    &[
                        "sunset.jpg",
                        &picviewer::i18n::t(picviewer::platform::current().trash_name()),
                    ],
                ),
                Some("Do not ask again".to_string()),
                "Move to Trash",
                cx,
            )
        })
    });
    save(&mut cx, delete_handle, "delete.png", (430., 162.));

    let apps = vec![
        OpenWithApp {
            name: "Preview".into(),
            path: PathBuf::from("/System/Applications/Preview.app"),
            subtitle: "/System/Applications".into(),
        },
        OpenWithApp {
            name: "Photos".into(),
            path: PathBuf::from("/System/Applications/Photos.app"),
            subtitle: "/System/Applications".into(),
        },
    ];
    let (open_with_handle, _) = snapshot::open(&mut cx, 460., 380., move |_, cx| {
        cx.new(move |cx| OpenWithDialog::new(apps.clone(), PathBuf::from("/tmp/sunset.jpg"), cx))
    });
    save(&mut cx, open_with_handle, "open-with.png", (460., 380.));
}
