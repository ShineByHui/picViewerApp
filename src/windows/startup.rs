//! Application startup, CLI handling and initial windows.

use super::dialogs::{open_about_window, open_alert, open_options_window, open_welcome_window};
use super::downloads::open_url;
use super::global_actions::{rebind_keys, register_global_actions};
use super::main_windows::{
    active_main_view, open_main_window, reopen_main_window, reveal_main_window_if_needed,
    save_active_window_geometry,
};
use crate::app_state::AppState;
use crate::{actions, app_menu, app_state};
use gpui_kit::App;
use std::path::PathBuf;

pub fn run() {
    crate::crash::install();
    // AppKit derives the application-menu title (and its Hide/Quit items) from
    // the process name. The dev binary is `picViewerApp`; show the display name
    // before NSApplication is created so macOS uses `PicViewerApp`.
    #[cfg(target_os = "macos")]
    set_macos_process_name();
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        show_cli_text(&format!(
            "picViewerApp {}\n\nUsage: picViewerApp [options] [file ...]\n\nOptions:\n  -h, --help       Show this help\n  -V, --version    Show the version\n      --settings   Open Settings on launch\n      --welcome    Open Welcome on launch\n      --about      Open About on launch",
            crate::theme::APP_VERSION
        ));
        return;
    }
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        show_cli_text(&format!("picViewerApp {}", crate::theme::APP_VERSION));
        return;
    }
    // Later launches forward their arguments to the running process and exit,
    // so opening five files from the file manager shares one decoder cache
    // instead of starting five processes.
    let instance = crate::platform::single_instance::acquire(&args[1..]);
    let server = match instance {
        crate::platform::single_instance::Instance::Secondary => return,
        crate::platform::single_instance::Instance::Primary(server) => Some(server),
        crate::platform::single_instance::Instance::Disabled => None,
    };
    // jpeg-decoder decodes on the rayon global pool; cap it at half the
    // logical cores so concurrent decode + resample leaves room for the GPUI
    // executor (bench --large measured ~1.6x decode slowdown otherwise).
    let decode_threads = std::thread::available_parallelism()
        .map(|cores| cores.get())
        .unwrap_or(4)
        / 2;
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(decode_threads.max(1))
        .build_global();
    crate::log_info!("starting picViewerApp {}", crate::theme::APP_VERSION);
    cleanup_stale_temp_files();
    let open_settings = args.iter().any(|arg| arg == "--settings");
    let open_welcome = args.iter().any(|arg| arg == "--welcome");
    let open_about = args.iter().any(|arg| arg == "--about");
    let (open_tx, mut open_rx) = futures::channel::mpsc::unbounded::<Vec<String>>();
    let application = gpui_kit::application()
        .with_http_client(std::sync::Arc::new(crate::net::UreqHttpClient::new()));
    application.on_open_urls(move |urls| {
        let _ = open_tx.unbounded_send(urls);
    });
    // Dock icon click / reactivation after every window was hidden: AppKit
    // only calls this when it sees no open windows.
    application.on_reopen(reopen_main_window);
    application.run(move |cx: &mut App| {
        gpui_kit::init(cx);
        crate::load_fonts(cx);
        app_state::init(cx);
        crate::i18n::init(&app_state::state(cx).prefs.options.language);
        // Older builds registered every opened file with the system; clear the
        // leftovers while the feature is off so the Dock menu stays empty.
        let settings = &app_state::state(cx).prefs.options;
        if !settings.save_recents || !settings.system_recents {
            crate::platform::current().clear_recent_documents();
        }

        register_global_actions(cx);
        let quit_subscription = cx.on_app_quit(|cx| {
            save_active_window_geometry(cx);
            async {}
        });
        cx.global_mut::<AppState>().windows.quit_subscription = Some(quit_subscription);
        rebind_keys(cx);
        cx.spawn(async move |cx| {
            use futures::StreamExt as _;
            while let Some(urls) = open_rx.next().await {
                cx.update(move |cx| handle_open_urls(cx, urls));
            }
        })
        .detach();
        app_menu::install(cx);
        install_dock_menu(cx);
        if let Some(server) = server {
            let (forward_tx, mut forward_rx) = futures::channel::mpsc::unbounded::<Vec<String>>();
            server.set_handler(move |args| {
                let _ = forward_tx.unbounded_send(args);
            });
            cx.spawn(async move |cx| {
                use futures::StreamExt as _;
                while let Some(args) = forward_rx.next().await {
                    cx.update(move |cx| handle_forwarded_args(cx, args));
                }
            })
            .detach();
        }

        let initial_files: Vec<PathBuf> = std::env::args()
            .skip(1)
            .filter(|arg| !arg.starts_with('-'))
            .map(PathBuf::from)
            .collect();
        let mut files = initial_files.into_iter();
        let first = files.next();
        open_main_window(cx, first);
        for path in files {
            open_main_window(cx, Some(path));
        }

        if !app_state::state(cx).prefs.first_launch {
            {
                let state = cx.global_mut::<AppState>();
                state.prefs.first_launch = true;
                state.prefs.config_version = crate::theme::APP_VERSION.to_string();
                state.save();
            }
            open_welcome_window(cx);
        }

        if open_settings {
            open_options_window(cx);
        }
        if open_welcome {
            open_welcome_window(cx);
        }
        if open_about {
            open_about_window(cx);
        }

        // A corrupt settings file was moved aside during `Preferences::load`;
        // tell the user where the backup went instead of silently resetting.
        let config_warning = cx.global_mut::<AppState>().prefs.config_warning.take();
        if let Some(warning) = config_warning {
            open_alert(cx, warning);
        }

        cx.activate(true);
    });
}
#[cfg(target_os = "macos")]
fn set_macos_process_name() {
    use objc2::runtime::AnyObject;

    let Ok(name) = std::ffi::CString::new(crate::theme::APP_DISPLAY_NAME) else {
        return;
    };
    objc2::rc::autoreleasepool(|_| unsafe {
        let ns_name: *mut AnyObject = objc2::msg_send![
            objc2::class!(NSString),
            stringWithUTF8String: name.as_ptr()
        ];
        if ns_name.is_null() {
            return;
        }
        let process_info: *mut AnyObject =
            objc2::msg_send![objc2::class!(NSProcessInfo), processInfo];
        let _: () = objc2::msg_send![process_info, setProcessName: ns_name];
    });
}

fn handle_open_urls(cx: &mut App, urls: Vec<String>) {
    let mut paths = Vec::new();
    for url in urls {
        if url.starts_with("file://") {
            if let Ok(parsed) = url::Url::parse(&url)
                && let Ok(path) = parsed.to_file_path()
            {
                paths.push(path);
            }
        } else if url.starts_with("http://") || url.starts_with("https://") {
            open_url(cx, url);
        }
    }
    open_paths(cx, paths);
}

#[derive(Debug, PartialEq, Eq)]
enum ForwardedArg {
    Settings,
    Welcome,
    About,
    Url(String),
    Path(String),
    Flag,
}

fn classify_forwarded_arg(arg: String) -> ForwardedArg {
    match arg.as_str() {
        "--settings" => ForwardedArg::Settings,
        "--welcome" => ForwardedArg::Welcome,
        "--about" => ForwardedArg::About,
        _ if arg.starts_with("http://") || arg.starts_with("https://") => ForwardedArg::Url(arg),
        _ if arg.starts_with('-') => ForwardedArg::Flag,
        _ => ForwardedArg::Path(arg),
    }
}

/// A forwarded launch from another process (single instance on Windows, Linux
/// and macOS): reconstruct the behaviour a fresh start would give the same
/// arguments.
fn handle_forwarded_args(cx: &mut App, args: Vec<String>) {
    let mut paths = Vec::new();
    let mut urls = Vec::new();
    let mut open_settings = false;
    let mut open_welcome = false;
    let mut open_about = false;
    for arg in args {
        match classify_forwarded_arg(arg) {
            ForwardedArg::Settings => open_settings = true,
            ForwardedArg::Welcome => open_welcome = true,
            ForwardedArg::About => open_about = true,
            ForwardedArg::Url(url) => urls.push(url),
            ForwardedArg::Path(path) => paths.push(PathBuf::from(path)),
            ForwardedArg::Flag => {}
        }
    }
    let had_content = !paths.is_empty() || !urls.is_empty();
    for url in urls {
        open_url(cx, url);
    }
    open_paths(cx, paths);
    if open_settings {
        open_options_window(cx);
    }
    if open_welcome {
        open_welcome_window(cx);
    }
    if open_about {
        open_about_window(cx);
    }
    // A bare relaunch (`picViewerApp` with no arguments) forwards an empty
    // batch. Without this the user only sees the app activate and nothing
    // else, even when the existing window is hidden or buried.
    if !had_content && !open_settings && !open_welcome && !open_about {
        reopen_main_window(cx);
    }
    cx.activate(true);
}

/// Finder/Explorer opens the first file into the active window and gives each
/// remaining file its own window; qView only reuses an empty one when the
/// launch came from a "new document" style entry point.
fn open_paths(cx: &mut App, paths: Vec<PathBuf>) {
    let mut paths = paths.into_iter();
    if let Some(first) = paths.next() {
        reveal_main_window_if_needed(cx);
        if let Some(view) = active_main_view(cx) {
            view.update(cx, |main, cx| main.open_path_from_dialog(first, cx));
        } else {
            open_main_window(cx, Some(first));
        }
    }
    for path in paths {
        open_main_window(cx, Some(path));
    }
}
/// Dock menu, mirroring qView's New Window + Open entries.
fn install_dock_menu(cx: &mut App) {
    use gpui_kit::MenuItem;

    cx.set_dock_menu(vec![
        MenuItem::action(crate::i18n::t("New Window"), actions::NewWindow),
        MenuItem::action(crate::i18n::t("Open..."), actions::Open),
    ]);
}
/// Remove `picviewer-url-*` / `picviewer-clipboard-*` files left behind by a
/// crash. Only files older than a day are removed, so a concurrently running
/// instance is not disturbed.
fn cleanup_stale_temp_files() {
    const MAX_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 3600);
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !crate::temp_file::is_app_temp_file(name) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        if now
            .duration_since(modified)
            .map(|age| age > MAX_AGE)
            .unwrap_or(false)
        {
            let _ = std::fs::remove_file(path);
        }
    }
}
/// Where `--help` / `--version` text goes.
///
/// Released Windows builds use the GUI subsystem and therefore have no console,
/// so the text has to come back as a dialog; everywhere else it stays on stdout.
fn show_cli_text(text: &str) {
    #[cfg(all(windows, not(debug_assertions)))]
    crate::platform::message_box("picViewerApp", text);
    #[cfg(not(all(windows, not(debug_assertions))))]
    println!("{text}");
}

#[cfg(test)]
mod tests {
    use super::{ForwardedArg, classify_forwarded_arg};

    #[test]
    fn forwarded_urls_are_not_treated_as_file_paths() {
        assert_eq!(
            classify_forwarded_arg("https://example.com/a.png".into()),
            ForwardedArg::Url("https://example.com/a.png".into())
        );
        assert_eq!(
            classify_forwarded_arg("http://example.com/a.png".into()),
            ForwardedArg::Url("http://example.com/a.png".into())
        );
        assert_eq!(
            classify_forwarded_arg("/tmp/a.png".into()),
            ForwardedArg::Path("/tmp/a.png".into())
        );
        assert_eq!(
            classify_forwarded_arg("--settings".into()),
            ForwardedArg::Settings
        );
        assert_eq!(
            classify_forwarded_arg("--welcome".into()),
            ForwardedArg::Welcome
        );
        assert_eq!(
            classify_forwarded_arg("--about".into()),
            ForwardedArg::About
        );
        assert_eq!(classify_forwarded_arg("-h".into()), ForwardedArg::Flag);
    }
}
