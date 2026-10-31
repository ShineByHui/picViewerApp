//! Names of temporary files created by older builds.
//!
//! Clipboard and downloaded images are decoded from memory now, but earlier
//! versions wrote them to the temp directory. Startup still removes leftovers.

pub(crate) const URL_PREFIX: &str = "picviewer-url-";
pub(crate) const CLIPBOARD_PREFIX: &str = "picviewer-clipboard-";

/// Whether `name` is one of this application's temporary image files.
pub(crate) fn is_app_temp_file(name: &str) -> bool {
    name.starts_with(URL_PREFIX) || name.starts_with(CLIPBOARD_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_application_temp_files() {
        assert!(is_app_temp_file("picviewer-url-123-0.png"));
        assert!(is_app_temp_file("picviewer-clipboard-123-0.png"));
        assert!(!is_app_temp_file("settings.json"));
    }
}
