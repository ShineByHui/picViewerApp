//! Freedesktop desktop-entry discovery for the "Open With" menus.
//!
//! macOS asks LaunchServices; on Linux the equivalent source is the
//! `applications/*.desktop` files exported through XDG data directories. This
//! module caches the parsed entries, filters them by the file's MIME type and
//! launches the chosen entry (preferring `gio`, which understands D-Bus
//! activation and terminal entries).

use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

use super::OpenWithApp;
use crate::errors::FileOpError;

#[derive(Clone, Debug)]
struct DesktopApp {
    name: String,
    desktop_path: PathBuf,
    exec: String,
    icon: Option<String>,
    mime_types: Vec<String>,
}

static CACHE: OnceLock<std::sync::RwLock<(Option<String>, Vec<DesktopApp>)>> = OnceLock::new();

/// Applications registered for `path`'s MIME type, sorted by name.
pub(crate) fn list_open_with_apps(path: &Path, limit: Option<usize>) -> Vec<OpenWithApp> {
    list_matching(apps(), path, limit)
}

fn list_matching(apps: Vec<DesktopApp>, path: &Path, limit: Option<usize>) -> Vec<OpenWithApp> {
    let Some(file_mime) = mime_for_path(path) else {
        return Vec::new();
    };
    let category = file_mime
        .split_once('/')
        .map(|(kind, _)| kind)
        .unwrap_or("");
    let wildcard = format!("{category}/*");

    let mut matches: Vec<OpenWithApp> = apps
        .into_iter()
        .filter(|app| app_matches(app, file_mime, &wildcard))
        .filter(|app| !opens_itself(&app.exec))
        .map(|app| OpenWithApp {
            name: app.name,
            path: app.desktop_path,
            subtitle: String::new(),
        })
        .collect();
    matches.sort_by_cached_key(|app| app.name.to_lowercase());
    // The same desktop entry can surface under several names; after sorting by
    // name those duplicates are not adjacent, so keep the first occurrence of
    // each path instead of `dedup_by`.
    let mut seen = HashSet::new();
    matches.retain(|app| seen.insert(app.path.clone()));
    if let Some(limit) = limit {
        matches.truncate(limit);
    }
    matches
}

/// Launch `path` with the application behind a `.desktop` file, or directly
/// with an executable chosen through "Other...".
pub(crate) fn open_with(path: &Path, app: &Path) -> Result<(), FileOpError> {
    let is_desktop_entry = app
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("desktop"));
    if !is_desktop_entry {
        return launch_program(app, path);
    }
    launch_desktop_entry(app, path)
}

fn launch_program(program: &Path, path: &Path) -> Result<(), FileOpError> {
    Command::new(program)
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|error| {
            FileOpError::from(format!("could not launch {}: {error}", program.display()))
        })
}

fn launch_desktop_entry(desktop: &Path, path: &Path) -> Result<(), FileOpError> {
    // `gio` handles Exec field codes, D-Bus activation and Terminal=true.
    if let Ok(status) = Command::new("gio")
        .arg("launch")
        .arg(desktop)
        .arg(path)
        .status()
        && status.success()
    {
        return Ok(());
    }
    launch_desktop_entry_fallback(desktop, path)
}

/// Launch a `.desktop` entry directly, bypassing `gio` (used when `gio` is
/// missing or refuses the entry).
fn launch_desktop_entry_fallback(desktop: &Path, path: &Path) -> Result<(), FileOpError> {
    let text = fs::read_to_string(desktop).map_err(|error| {
        FileOpError::from(format!("could not read {}: {error}", desktop.display()))
    })?;
    let Some(app) = parse_entry_with_names(desktop, &text, &[]) else {
        return Err(FileOpError::from(format!(
            "{} is not a launchable desktop entry",
            desktop.display()
        )));
    };
    let Some(argv) = expand_exec(&app.exec, path, app.icon.as_deref()) else {
        return Err(FileOpError::from(format!(
            "{} has an empty Exec line",
            desktop.display()
        )));
    };
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| FileOpError::from("desktop entry has no command"))?;
    Command::new(program)
        .args(args)
        .spawn()
        .map(|_| ())
        .map_err(|error| FileOpError::from(format!("could not launch {program}: {error}")))
}

fn app_matches(app: &DesktopApp, file_mime: &str, wildcard: &str) -> bool {
    app.mime_types.iter().any(|mime| {
        mime == file_mime || mime == "*/*" || (!wildcard.is_empty() && mime == wildcard)
    })
}

fn apps() -> Vec<DesktopApp> {
    let language = crate::i18n::language();
    let cache = CACHE.get_or_init(|| std::sync::RwLock::new((None, Vec::new())));
    let mut guard = cache
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.0.as_deref() != Some(language.as_str()) {
        let names = name_candidates(&language);
        *guard = (Some(language), discover(&names));
    }
    guard.1.clone()
}

fn discover(name_candidates: &[String]) -> Vec<DesktopApp> {
    discover_in(&data_dirs(), name_candidates)
}

fn discover_in(dirs: &[PathBuf], name_candidates: &[String]) -> Vec<DesktopApp> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for dir in dirs {
        let applications = dir.join("applications");
        let mut files = Vec::new();
        collect_desktop_files(&applications, 0, &mut files);
        files.sort();
        for file in files {
            let Some(id) = desktop_id(&applications, &file) else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            if let Some(app) = parse_entry_with_names(&file, &text, name_candidates) {
                apps.push(app);
            }
        }
    }
    apps
}

fn data_dirs() -> Vec<PathBuf> {
    data_dirs_from(
        env::var_os("XDG_DATA_HOME").as_deref(),
        env::var_os("HOME").as_deref(),
        env::var("XDG_DATA_DIRS").ok().as_deref(),
    )
}

fn data_dirs_from(
    data_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
    data_dirs: Option<&str>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let data_home = data_home
        .map(PathBuf::from)
        .or_else(|| home.map(|home| PathBuf::from(home).join(".local/share")));
    if let Some(dir) = data_home {
        dirs.push(dir);
    }
    let data_dirs = data_dirs.unwrap_or("/usr/local/share:/usr/share");
    dirs.extend(
        data_dirs
            .split(':')
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from),
    );
    dirs
}

fn collect_desktop_files(dir: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    if depth > 3 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_desktop_files(&path, depth + 1, files);
        } else if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("desktop"))
        {
            files.push(path);
        }
    }
}

fn desktop_id(root: &Path, file: &Path) -> Option<String> {
    let relative = file.strip_prefix(root).ok()?;
    let id = relative.to_string_lossy().replace('/', "-");
    Some(id)
}

fn parse_entry_with_names(
    path: &Path,
    text: &str,
    name_candidates: &[String],
) -> Option<DesktopApp> {
    let mut in_entry = false;
    let mut is_application = false;
    let mut hidden = false;
    let mut terminal = false;
    let mut name = None;
    let mut localized_names: Vec<(String, String)> = Vec::new();
    let mut exec = None;
    let mut icon = None;
    let mut try_exec = None;
    let mut mime_types = Vec::new();

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key {
            "Type" => is_application = value == "Application",
            "Hidden" => hidden = value.eq_ignore_ascii_case("true"),
            "NoDisplay" => hidden |= value.eq_ignore_ascii_case("true"),
            "Terminal" => terminal = value.eq_ignore_ascii_case("true"),
            "Name" => name = Some(value.to_string()),
            "Exec" => exec = Some(value.to_string()),
            "Icon" => icon = Some(value.to_string()),
            "TryExec" => try_exec = Some(value.to_string()),
            "MimeType" => {
                mime_types = value
                    .split(';')
                    .map(str::trim)
                    .filter(|mime| !mime.is_empty())
                    .map(String::from)
                    .collect();
            }
            key if key.starts_with("Name[") && key.ends_with(']') => {
                localized_names.push((key[5..key.len() - 1].to_string(), value.to_string()));
            }
            _ => {}
        }
    }

    let exec = exec?;
    if !is_application || hidden || terminal || mime_types.is_empty() {
        return None;
    }
    if try_exec
        .as_deref()
        .is_some_and(|program| !command_exists(program))
    {
        return None;
    }
    runnable_command(&exec)?;

    let name = name_candidates
        .iter()
        .find_map(|candidate| {
            localized_names
                .iter()
                .find(|(language, _)| language == candidate)
                .map(|(_, value)| value.clone())
        })
        .or(name)?;

    Some(DesktopApp {
        name,
        desktop_path: path.to_path_buf(),
        exec,
        icon,
        mime_types,
    })
}

fn runnable_command(exec: &str) -> Option<()> {
    let argv = split_exec(exec);
    let program = argv.first()?;
    (!program.is_empty()).then_some(())
}

fn command_exists(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    env::var_os("PATH")
        .map(|paths| {
            env::split_paths(&paths).any(|dir| {
                let candidate = dir.join(program);
                candidate.is_file()
            })
        })
        .unwrap_or(false)
}

fn opens_itself(exec: &str) -> bool {
    split_exec(exec)
        .first()
        .and_then(|program| Path::new(program).file_name())
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == crate::consts::APP_NAME)
}

fn mime_for_path(path: &Path) -> Option<&'static str> {
    if let Some(mime) = mime_guess::from_path(path).first_raw() {
        return Some(mime);
    }
    // Formats the `mime_guess` table may not know yet.
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "jxl" => "image/jxl",
        "jp2" | "j2k" | "jpf" | "jpx" => "image/jp2",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "avif" => "image/avif",
        "qoi" => "image/qoi",
        "dds" => "image/vnd-ms.dds",
        "hdr" => "image/vnd.radiance",
        "exr" => "image/x-exr",
        "ff" => "image/x-farbfeld",
        "tga" => "image/x-tga",
        "pnm" | "ppm" | "pgm" | "pbm" => "image/x-portable-anymap",
        _ => return None,
    })
}

fn name_candidates(language: &str) -> Vec<String> {
    let mut names = vec![language.to_string()];
    match language {
        "zh_Hans" => {
            names.push("zh_CN".to_string());
            names.push("zh".to_string());
        }
        "zh_Hant" => {
            names.push("zh_TW".to_string());
            names.push("zh_HK".to_string());
            names.push("zh".to_string());
        }
        _ => {
            if let Some(base) = language.split('_').next()
                && base != language
            {
                names.push(base.to_string());
            }
        }
    }
    names
}

/// Split a desktop-entry `Exec` value into arguments (Desktop Entry spec:
/// double quotes group, backslash escapes inside quotes).
fn split_exec(exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = exec.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if in_quotes => match chars.peek() {
                Some('"' | '\\' | '$' | '`') => {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                    }
                }
                _ => current.push('\\'),
            },
            '"' => in_quotes = !in_quotes,
            ch if ch.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            ch => current.push(ch),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

/// Expand `Exec` field codes. Returns `None` when the command is empty.
fn expand_exec(exec: &str, path: &Path, icon: Option<&str>) -> Option<Vec<String>> {
    let file = path.to_string_lossy();
    let mut argv = Vec::new();
    let mut had_file = false;
    for token in split_exec(exec) {
        let mut expanded = String::new();
        let mut chars = token.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch != '%' {
                expanded.push(ch);
                continue;
            }
            match chars.next() {
                Some('f' | 'F' | 'u' | 'U') => {
                    had_file = true;
                    expanded.push_str(&file);
                }
                Some('%') => expanded.push('%'),
                Some('i') => {
                    if let Some(icon) = icon {
                        argv.push("--icon".to_string());
                        argv.push(icon.to_string());
                    }
                }
                Some(_) => {}
                None => expanded.push('%'),
            }
        }
        if !expanded.is_empty() {
            argv.push(expanded);
        }
    }
    if argv.is_empty() {
        return None;
    }
    if !had_file {
        argv.push(file.into_owned());
    }
    Some(argv)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(text: &str) -> Option<DesktopApp> {
        parse_entry_with_names(
            Path::new("/usr/share/applications/test.desktop"),
            text,
            &["zh_CN".into()],
        )
    }

    #[test]
    fn filters_hidden_and_terminal_entries() {
        let base =
            "[Desktop Entry]\nType=Application\nName=Viewer\nExec=viewer %f\nMimeType=image/png;\n";
        assert!(entry(base).is_some());
        assert!(entry(&base.replace("Name=Viewer", "Name=Viewer\nNoDisplay=true")).is_none());
        assert!(entry(&base.replace("Name=Viewer", "Name=Viewer\nTerminal=true")).is_none());
        assert!(entry(&base.replace("Type=Application", "Type=Link")).is_none());
    }

    #[test]
    fn prefers_localized_names() {
        let text = "[Desktop Entry]\nType=Application\nName=Viewer\nName[zh_CN]=看图\nExec=viewer %f\nMimeType=image/png;\n";
        assert_eq!(entry(text).unwrap().name, "看图");
    }

    #[test]
    fn expands_exec_field_codes() {
        let path = Path::new("/tmp/a b.png");
        assert_eq!(
            expand_exec("viewer --open %f", path, None).unwrap(),
            vec!["viewer", "--open", "/tmp/a b.png"]
        );
        assert_eq!(
            expand_exec("viewer %F", path, Some("ic")).unwrap(),
            vec!["viewer", "/tmp/a b.png"]
        );
        assert_eq!(
            expand_exec("viewer %i", path, Some("ic")).unwrap(),
            vec!["viewer", "--icon", "ic", "/tmp/a b.png"]
        );
        assert_eq!(
            expand_exec("\"my viewer\" %f", path, None).unwrap(),
            vec!["my viewer", "/tmp/a b.png"]
        );
        assert!(expand_exec("", path, None).is_none());
    }

    #[test]
    fn splits_quoted_arguments() {
        assert_eq!(
            split_exec("\"C:\\Program Files\\app.exe\" --open"),
            vec!["C:\\Program Files\\app.exe", "--open"]
        );
    }

    #[test]
    fn matches_mime_wildcards() {
        let app = |mime: &str| DesktopApp {
            name: "Viewer".into(),
            desktop_path: PathBuf::from("/usr/share/applications/viewer.desktop"),
            exec: "viewer %f".into(),
            icon: None,
            mime_types: vec![mime.to_string()],
        };
        assert!(app_matches(&app("image/png"), "image/png", "image/*"));
        assert!(app_matches(&app("image/*"), "image/png", "image/*"));
        assert!(app_matches(&app("*/*"), "image/png", "image/*"));
        assert!(!app_matches(&app("image/jpeg"), "image/png", "image/*"));
    }

    struct TempTree(PathBuf);

    impl TempTree {
        fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "picviewer-open-with-{tag}-{}-{sequence}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn join(&self, relative: &str) -> PathBuf {
            self.0.join(relative)
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_file(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    fn write_executable(path: &Path, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        write_file(path, script);
        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).unwrap();
    }

    fn wait_for_text(path: &Path) -> String {
        for _ in 0..200 {
            if let Ok(text) = fs::read_to_string(path)
                && !text.is_empty()
            {
                return text;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{} was never written", path.display());
    }

    #[test]
    fn data_dirs_prefer_xdg_data_home_and_split_data_dirs() {
        use std::ffi::OsStr;
        assert_eq!(
            data_dirs_from(
                Some(OsStr::new("/data/home")),
                Some(OsStr::new("/home/user")),
                Some("/opt/share:/usr/share:"),
            ),
            vec![
                PathBuf::from("/data/home"),
                PathBuf::from("/opt/share"),
                PathBuf::from("/usr/share"),
            ]
        );
        assert_eq!(
            data_dirs_from(None, Some(OsStr::new("/home/user")), None),
            vec![
                PathBuf::from("/home/user/.local/share"),
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        );
    }

    #[test]
    fn temporary_desktop_entries_drive_discovery_and_filtering() {
        let temp = TempTree::new("discover");
        let data = temp.join("data");
        let applications = data.join("applications");
        write_file(
            &applications.join("viewer.desktop"),
            "[Desktop Entry]\nType=Application\nName=Viewer\nName[zh_CN]=看图\nExec=viewer %f\nMimeType=image/png;\n",
        );
        write_file(
            &applications.join("kde/photos.desktop"),
            "[Desktop Entry]\nType=Application\nName=Photos\nExec=photos %f\nMimeType=image/*;\n",
        );
        write_file(
            &applications.join("hidden.desktop"),
            "[Desktop Entry]\nType=Application\nName=Hidden\nHidden=true\nExec=hidden %f\nMimeType=image/png;\n",
        );
        write_file(
            &applications.join("terminal.desktop"),
            "[Desktop Entry]\nType=Application\nName=Terminal\nTerminal=true\nExec=term %f\nMimeType=image/png;\n",
        );
        write_file(
            &applications.join("text.desktop"),
            "[Desktop Entry]\nType=Application\nName=Text\nExec=text %f\nMimeType=text/plain;\n",
        );
        write_file(
            &applications.join("self.desktop"),
            "[Desktop Entry]\nType=Application\nName=Self\nExec=picViewerApp %f\nMimeType=image/png;\n",
        );
        let second = temp.join("second");
        write_file(
            &second.join("applications/viewer.desktop"),
            "[Desktop Entry]\nType=Application\nName=Shadowed\nExec=shadow %f\nMimeType=image/png;\n",
        );
        write_file(
            &second.join("applications/other.desktop"),
            "[Desktop Entry]\nType=Application\nName=Other\nExec=other %f\nMimeType=image/jpeg;\n",
        );

        let apps = discover_in(&[data, second], &["zh_CN".to_string()]);
        let discovered: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(discovered, vec!["Photos", "Self", "Text", "看图", "Other"]);

        let listed = list_matching(apps.clone(), Path::new("/tmp/photo.png"), None);
        let names: Vec<&str> = listed.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, vec!["Photos", "看图"]);
        assert_eq!(listed[0].path, applications.join("kde/photos.desktop"));
        assert_eq!(listed[1].path, applications.join("viewer.desktop"));

        let limited = list_matching(apps.clone(), Path::new("/tmp/photo.png"), Some(1));
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].name, "Photos");

        // The same desktop file under two names collapses to one entry after
        // sorting by name.
        let duplicate = DesktopApp {
            name: "Aaa".into(),
            desktop_path: applications.join("viewer.desktop"),
            exec: "viewer %f".into(),
            icon: None,
            mime_types: vec!["image/png".into()],
        };
        let deduped = list_matching(
            vec![duplicate, apps[0].clone(), apps[1].clone()],
            Path::new("/tmp/photo.png"),
            None,
        );
        let deduped_names: Vec<&str> = deduped.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(deduped_names, vec!["Aaa", "Photos"]);
    }

    #[test]
    fn desktop_entry_fallback_launches_its_exec_with_the_file() {
        let temp = TempTree::new("launch-entry");
        let log = temp.join("launched");
        let launcher = temp.join("launcher.sh");
        write_executable(
            &launcher,
            &format!("#!/bin/sh\nprintf '%s' \"$1\" > '{}'\n", log.display()),
        );
        let desktop = temp.join("launcher.desktop");
        write_file(
            &desktop,
            &format!(
                "[Desktop Entry]\nType=Application\nName=Launcher\nExec={} %f\nMimeType=image/png;\n",
                launcher.display()
            ),
        );
        let image = temp.join("photo one.png");
        fs::write(&image, b"x").unwrap();

        launch_desktop_entry_fallback(&desktop, &image).expect("the fallback should spawn");
        assert_eq!(wait_for_text(&log), image.display().to_string());

        let bad = temp.join("bad.desktop");
        write_file(
            &bad,
            "[Desktop Entry]\nType=Link\nName=Bad\nExec=viewer %f\nMimeType=image/png;\n",
        );
        assert!(launch_desktop_entry_fallback(&bad, &image).is_err());
    }

    #[test]
    fn open_with_direct_executable_passes_the_file() {
        let temp = TempTree::new("launch-direct");
        let log = temp.join("launched");
        let launcher = temp.join("launcher.sh");
        write_executable(
            &launcher,
            &format!("#!/bin/sh\nprintf '%s' \"$1\" > '{}'\n", log.display()),
        );
        let image = temp.join("photo.png");
        fs::write(&image, b"x").unwrap();

        open_with(&image, &launcher).expect("the executable should spawn");
        assert_eq!(wait_for_text(&log), image.display().to_string());
    }
}
