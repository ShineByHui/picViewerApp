//! Typed application errors.
//!
//! These wrap the human-readable messages the UI already shows. `Display`
//! keeps the existing English source strings (the i18n catalogs are keyed by
//! them), while `kind` lets callers distinguish decode, I/O and platform
//! failures without parsing text.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageErrorKind {
    Io,
    Metadata,
    Unsupported,
    Decode,
    Color,
    Transform,
    Cancelled,
    Other,
}

impl ImageErrorKind {
    /// Numeric code matching Qt's `QImageReader::ImageReaderError`, which is
    /// what qView appends to its error message as `(Error N)`.
    pub fn qview_error_code(self) -> u8 {
        match self {
            // FileNotFoundError
            Self::Io => 1,
            // UnsupportedFormatError
            Self::Unsupported => 3,
            // InvalidDataError
            Self::Metadata | Self::Decode => 4,
            // UnknownError
            Self::Color | Self::Transform | Self::Cancelled | Self::Other => 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ImageError {
    kind: ImageErrorKind,
    message: String,
}

impl ImageError {
    pub fn new(kind: ImageErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn kind(&self) -> ImageErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn with_kind(mut self, kind: ImageErrorKind) -> Self {
        self.kind = kind;
        self
    }

    /// Keep a more specific kind set by a lower layer; fill in `kind` only when
    /// the error is still unclassified.
    pub fn or_kind(self, kind: ImageErrorKind) -> Self {
        if self.kind == ImageErrorKind::Other {
            self.with_kind(kind)
        } else {
            self
        }
    }
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ImageError {}

impl From<String> for ImageError {
    fn from(message: String) -> Self {
        Self::new(ImageErrorKind::Other, message)
    }
}

impl From<&str> for ImageError {
    fn from(message: &str) -> Self {
        Self::new(ImageErrorKind::Other, message)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileOpErrorKind {
    DeleteBlocked,
    Trash,
    Restore,
    Rename,
    OpenWith,
    Io,
    Other,
}

#[derive(Clone, Debug)]
pub struct FileOpError {
    kind: FileOpErrorKind,
    message: String,
}

impl FileOpError {
    pub fn new(kind: FileOpErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn kind(&self) -> FileOpErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn or_kind(self, kind: FileOpErrorKind) -> Self {
        if self.kind == FileOpErrorKind::Other {
            Self::new(kind, self.message)
        } else {
            self
        }
    }
}

impl fmt::Display for FileOpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for FileOpError {}

impl From<String> for FileOpError {
    fn from(message: String) -> Self {
        Self::new(FileOpErrorKind::Other, message)
    }
}

impl From<&str> for FileOpError {
    fn from(message: &str) -> Self {
        Self::new(FileOpErrorKind::Other, message)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlatformErrorKind {
    Http,
    Other,
}

#[derive(Clone, Debug)]
pub struct PlatformError {
    kind: PlatformErrorKind,
    message: String,
}

impl PlatformError {
    pub fn new(kind: PlatformErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn kind(&self) -> PlatformErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn or_kind(self, kind: PlatformErrorKind) -> Self {
        if self.kind == PlatformErrorKind::Other {
            Self::new(kind, self.message)
        } else {
            self
        }
    }
}

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PlatformError {}

impl From<String> for PlatformError {
    fn from(message: String) -> Self {
        Self::new(PlatformErrorKind::Other, message)
    }
}

impl From<&str> for PlatformError {
    fn from(message: &str) -> Self {
        Self::new(PlatformErrorKind::Other, message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qview_error_codes_match_qt_image_reader() {
        assert_eq!(ImageErrorKind::Io.qview_error_code(), 1);
        assert_eq!(ImageErrorKind::Unsupported.qview_error_code(), 3);
        assert_eq!(ImageErrorKind::Metadata.qview_error_code(), 4);
        assert_eq!(ImageErrorKind::Decode.qview_error_code(), 4);
        assert_eq!(ImageErrorKind::Color.qview_error_code(), 0);
    }

    #[test]
    fn image_error_preserves_kind_and_message() {
        let error = ImageError::new(ImageErrorKind::Decode, "bad image");
        assert_eq!(error.kind(), ImageErrorKind::Decode);
        assert_eq!(error.to_string(), "bad image");
        assert_eq!(ImageError::from("plain").kind(), ImageErrorKind::Other);
        assert_eq!(
            error.with_kind(ImageErrorKind::Io).kind(),
            ImageErrorKind::Io
        );
    }

    #[test]
    fn specific_error_kinds_survive_coarse_classification() {
        let error = ImageError::new(ImageErrorKind::Io, "missing").or_kind(ImageErrorKind::Decode);
        assert_eq!(error.kind(), ImageErrorKind::Io);
    }

    #[test]
    fn file_and_platform_errors_display_their_message() {
        let file = FileOpError::new(FileOpErrorKind::Trash, "could not trash");
        assert_eq!(file.kind(), FileOpErrorKind::Trash);
        assert_eq!(file.to_string(), "could not trash");

        let platform = PlatformError::new(PlatformErrorKind::Http, "HTTP 500");
        assert_eq!(platform.kind(), PlatformErrorKind::Http);
        assert_eq!(platform.to_string(), "HTTP 500");
    }
}
