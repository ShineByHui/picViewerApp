//! Temporary files for clipboard images and downloads.
//!
//! These files are created with `create_new` (so an existing symlink is never
//! followed) and owner-only permissions on Unix.

use std::{
    fs::OpenOptions,
    io::{self, Write},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) const URL_PREFIX: &str = "picviewer-url-";
pub(crate) const CLIPBOARD_PREFIX: &str = "picviewer-clipboard-";

/// Write `bytes` to a new temporary file and return its path.
pub(crate) fn write_image(prefix: &str, extension: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    for attempt in 0..16 {
        let path = std::env::temp_dir().join(format!("{prefix}{stamp}-{attempt}.{extension}"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(mut file) => {
                file.write_all(bytes)?;
                file.flush()?;
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a unique temporary file",
    ))
}

/// Whether `name` is one of this application's temporary image files.
pub(crate) fn is_app_temp_file(name: &str) -> bool {
    name.starts_with(URL_PREFIX) || name.starts_with(CLIPBOARD_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_an_owner_only_file() {
        let path = write_image(CLIPBOARD_PREFIX, "png", b"temp image").expect("temp file");
        assert!(path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn recognises_application_temp_files() {
        assert!(is_app_temp_file("picviewer-url-123-0.png"));
        assert!(is_app_temp_file("picviewer-clipboard-123-0.png"));
        assert!(!is_app_temp_file("settings.json"));
    }
}
