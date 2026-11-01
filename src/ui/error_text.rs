//! Localized summaries for the technical error types.
//!
//! Decoder and platform messages stay in English because they are
//! diagnostics; every error page/dialog starts with a translated summary so
//! the UI remains readable in the selected language.

use gpui_kit::SharedString;

use crate::{
    errors::{FileOpError, FileOpErrorKind, ImageError, ImageErrorKind, PlatformError},
    i18n::{t, tf},
    platform,
};

/// One-line explanation for an image load failure.
pub fn image_summary(kind: ImageErrorKind) -> SharedString {
    match kind {
        ImageErrorKind::Io => t("The file may have been moved or deleted."),
        ImageErrorKind::Metadata => t("The image header could not be read."),
        ImageErrorKind::Unsupported => t("This image format is not supported."),
        ImageErrorKind::Decode => t("The image data could not be decoded."),
        ImageErrorKind::Color => t("The image's color profile could not be applied."),
        ImageErrorKind::Transform => t("The image could not be transformed."),
        ImageErrorKind::Cancelled | ImageErrorKind::Other => t("The image could not be opened."),
    }
}

/// Localized summary plus the decoder's technical message.
pub fn image_message(error: &ImageError) -> String {
    format!(
        "{}\n\n{}",
        image_summary(error.kind()).to_string(),
        error.message()
    )
}

/// qView's numeric code, formatted for the error page.
pub fn image_error_code(error: &ImageError) -> String {
    tf(
        "(Error {})",
        &[&error.kind().qview_error_code().to_string()],
    )
}

/// Localized summary plus the platform's technical error message.
pub fn file_op_message(error: &FileOpError) -> String {
    let summary = match error.kind() {
        FileOpErrorKind::DeleteBlocked => t("The file cannot be deleted.").to_string(),
        FileOpErrorKind::Trash => {
            let trash = t(platform::current().trash_name()).to_string();
            tf("The file could not be moved to the {}.", &[&trash])
        }
        FileOpErrorKind::Restore => t("The file could not be restored.").to_string(),
        FileOpErrorKind::Rename => t("The file could not be renamed.").to_string(),
        FileOpErrorKind::OpenWith => {
            t("The file could not be opened with the selected app.").to_string()
        }
        FileOpErrorKind::Io | FileOpErrorKind::Other => t("The file operation failed.").to_string(),
    };
    format!("{summary}\n\n{}", error.message())
}

/// Localized summary plus a network/platform technical error.
pub fn platform_message(error: &PlatformError) -> String {
    format!(
        "{}\n\n{}",
        t("The download failed.").to_string(),
        error.message()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_error_code_matches_qview() {
        let error = ImageError::new(ImageErrorKind::Decode, "bad data");
        assert_eq!(image_error_code(&error), "(Error 4)");
        assert!(image_message(&error).contains("bad data"));

        let unsupported = ImageError::new(ImageErrorKind::Unsupported, "nope");
        assert_eq!(image_error_code(&unsupported), "(Error 3)");
    }

    #[test]
    fn file_op_message_keeps_the_platform_detail() {
        let error = FileOpError::new(FileOpErrorKind::Rename, "permission denied");
        let message = file_op_message(&error);
        assert!(message.contains("permission denied"));
        assert!(message.contains("The file could not be renamed."));
    }
}
