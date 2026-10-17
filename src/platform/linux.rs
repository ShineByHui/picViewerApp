//! Linux/Unix implementation using the freedesktop Trash specification and
//! xdg-open.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use super::Platform;

pub(crate) static PLATFORM: LinuxPlatform = LinuxPlatform;

pub(crate) struct LinuxPlatform;

impl Platform for LinuxPlatform {
    fn move_to_trash(&self, path: &Path) -> Result<PathBuf, String> {
        let trash = trash_directory();
        let files = trash.join("files");
        let info = trash.join("info");
        fs::create_dir_all(&files)
            .and_then(|_| fs::create_dir_all(&info))
            .map_err(|error| format!("could not create Trash directory: {error}"))?;

        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_string());
        let (trashed_name, trashed_path) = unique_trash_name(&files, &name);
        fs::rename(path, &trashed_path)
            .map_err(|error| format!("could not move {} to Trash: {error}", path.display()))?;

        let original = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let info_path = info.join(format!("{trashed_name}.trashinfo"));
        let contents = format!(
            "[Trash Info]\nPath={}\nDeletionDate={}\n",
            percent_encode(&original.to_string_lossy()),
            chrono::Local::now().format("%Y-%m-%dT%H:%M:%S")
        );
        fs::write(&info_path, contents)
            .map_err(|error| format!("could not write Trash metadata: {error}"))?;
        Ok(trashed_path)
    }

    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), String> {
        let target = path.parent().unwrap_or_else(|| Path::new("."));
        Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("could not open folder: {error}"))
    }

    fn config_dir(&self) -> Option<PathBuf> {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            Some(PathBuf::from(xdg))
        } else {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
        }
    }

    fn is_hidden(&self, path: &Path) -> bool {
        path.file_name()
            .map(|name| name.to_string_lossy().starts_with('.'))
            .unwrap_or(false)
    }
}

fn trash_directory() -> PathBuf {
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
        PathBuf::from(data_home).join("Trash")
    } else if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home).join(".local/share/Trash")
    } else {
        std::env::temp_dir().join("picviewer-trash")
    }
}

fn unique_trash_name(files: &Path, name: &str) -> (String, PathBuf) {
    let mut candidate = name.to_string();
    let mut counter = 1;
    while files.join(&candidate).exists() {
        candidate = format!("{name}.{counter}");
        counter += 1;
    }
    let path = files.join(&candidate);
    (candidate, path)
}

fn percent_encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}
