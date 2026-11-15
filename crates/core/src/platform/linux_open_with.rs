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
    let Some(file_mime) = mime_for_path(path) else {
        return Vec::new();
    };
    let category = file_mime
        .split_once('/')
        .map(|(kind, _)| kind)
        .unwrap_or("");
    let wildcard = format!("{category}/*");

    let mut matches: Vec<OpenWithApp> = apps()
        .into_iter()
        .filter(|app| app_matches(app, file_mime, &wildcard))
        .filter(|app| !opens_itself(&app.exec))
        .map(|app| OpenWithApp {
            name: app.name,
            path: app.desktop_path,
            subtitle: String::new(),
        })
        .collect();
    matches.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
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
        return Command::new(app)
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| {
                FileOpError::from(format!("could not launch {}: {error}", app.display()))
            });
    }
    let desktop = app;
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
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for dir in data_dirs() {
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
    let mut dirs = Vec::new();
    let data_home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    if let Some(dir) = data_home {
        dirs.push(dir);
    }
    let data_dirs =
        env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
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
}
