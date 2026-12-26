//! Shared encoding/scaling for "Save Image As".
//!
//! The viewer works on BGRA `RenderImage`s; this module converts them to the
//! RGBA images the `image` encoders expect, applies the optional export scale,
//! and writes the requested format. All of it runs on a background executor.

use std::{
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use image::{ExtendedColorType, ImageEncoder, ImageFormat, RgbaImage};

pub const DEFAULT_JPEG_QUALITY: u8 = 92;

/// Formats offered by the export dialog, in display order.
pub const EXPORT_FORMATS: [ImageFormat; 2] = [ImageFormat::Png, ImageFormat::Jpeg];

#[derive(Clone, Debug)]
pub struct ExportOptions {
    pub format: ImageFormat,
    /// JPEG quality (1-100); ignored by the other formats.
    pub quality: u8,
    /// Percentage of the source size; 100 keeps the original pixels.
    pub scale_percent: u32,
    /// ICC profile describing the pixel data, embedded when the format
    /// supports it. `None` leaves the file untagged (the sRGB working space).
    pub icc: Option<Vec<u8>>,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: ImageFormat::Png,
            quality: DEFAULT_JPEG_QUALITY,
            scale_percent: 100,
            icc: None,
        }
    }
}

pub fn format_extension(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "jpg",
        _ => "png",
    }
}

pub fn format_label(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "JPEG",
        _ => "PNG",
    }
}

/// Replace (or add) the extension so it matches the chosen format. The native
/// save panel already filters by extension; this covers the GPUI fallback.
pub fn with_extension(path: &Path, format: ImageFormat) -> PathBuf {
    let mut path = path.to_path_buf();
    path.set_extension(format_extension(format));
    path
}

pub fn encode_rgba(rgba: &RgbaImage, options: ExportOptions) -> Result<Vec<u8>, String> {
    let mut output = Cursor::new(Vec::new());
    let (width, height) = rgba.dimensions();
    let icc = options.icc.as_deref();
    let encoded = match options.format {
        ImageFormat::Png => {
            let mut encoder = image::codecs::png::PngEncoder::new(&mut output);
            embed_icc(&mut encoder, icc)?;
            encoder.write_image(rgba.as_raw(), width, height, ExtendedColorType::Rgba8)
        }
        ImageFormat::Jpeg => {
            // JPEG has no alpha channel; convert instead of letting the encoder
            // guess what to do with the fourth component.
            let rgb = image::DynamicImage::ImageRgba8(rgba.clone()).into_rgb8();
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut output,
                options.quality.clamp(1, 100),
            );
            embed_icc(&mut encoder, icc)?;
            encoder.write_image(rgb.as_raw(), width, height, ExtendedColorType::Rgb8)
        }
        _ => return Err(crate::i18n::t("Unsupported image format.").to_string()),
    };
    encoded.map_err(|error| format!("could not encode image: {error}"))?;
    Ok(output.into_inner())
}

fn embed_icc(encoder: &mut impl ImageEncoder, icc: Option<&[u8]>) -> Result<(), String> {
    let Some(icc) = icc else {
        return Ok(());
    };
    encoder
        .set_icc_profile(icc.to_vec())
        .map_err(|error| format!("could not embed the color profile: {error}"))
}

/// Scale by `percent`, keeping the aspect ratio. 100% returns a copy so callers
/// can treat both paths uniformly.
pub fn scale_rgba(rgba: &RgbaImage, percent: u32) -> RgbaImage {
    let percent = percent.clamp(10, 400);
    if percent == 100 {
        return rgba.clone();
    }
    let width = (rgba.width() as u64 * percent as u64 / 100).max(1) as u32;
    let height = (rgba.height() as u64 * percent as u64 / 100).max(1) as u32;
    image::imageops::resize(rgba, width, height, image::imageops::FilterType::Lanczos3)
}

/// Copy extended attributes (and, on macOS, the ACL) between files.
/// Best-effort: a failure only loses tags, never the write itself.
/// Timestamps/mode are intentionally not copied, so a freshly written file
/// still looks newly modified.
pub fn copy_file_metadata(from: &Path, to: &Path) {
    #[cfg(target_os = "macos")]
    copy_metadata_with_copyfile(from, to);
    #[cfg(target_os = "linux")]
    copy_metadata_with_xattr(from, to);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = (from, to);
}

#[cfg(target_os = "macos")]
fn copy_metadata_with_copyfile(from: &Path, to: &Path) {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let (Ok(from), Ok(to)) = (
        CString::new(from.as_os_str().as_bytes()),
        CString::new(to.as_os_str().as_bytes()),
    ) else {
        return;
    };
    unsafe {
        let state = libc::copyfile_state_alloc();
        // No COPYFILE_STAT: copying stat would restore the old mtime.
        let flags = libc::COPYFILE_ACL | libc::COPYFILE_XATTR;
        let result = libc::copyfile(from.as_ptr(), to.as_ptr(), state, flags);
        if !state.is_null() {
            libc::copyfile_state_free(state);
        }
        if result != 0 {
            crate::log_debug!(
                "could not copy ACL/xattrs onto the temp file: {}",
                std::io::Error::last_os_error()
            );
        }
    }
}

#[cfg(target_os = "linux")]
fn copy_metadata_with_xattr(from: &Path, to: &Path) {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let (Ok(from), Ok(to)) = (
        CString::new(from.as_os_str().as_bytes()),
        CString::new(to.as_os_str().as_bytes()),
    ) else {
        return;
    };
    unsafe {
        let size = libc::listxattr(from.as_ptr(), std::ptr::null_mut(), 0);
        if size > 0 {
            let mut names = vec![0u8; size as usize];
            let read = libc::listxattr(
                from.as_ptr(),
                names.as_mut_ptr().cast::<libc::c_char>(),
                names.len(),
            );
            if read > 0 {
                names.truncate(read as usize);
                for name in names.split(|byte| *byte == 0) {
                    if name.is_empty() {
                        continue;
                    }
                    let Ok(name) = CString::new(name) else {
                        continue;
                    };
                    copy_one_xattr(from.as_ptr(), to.as_ptr(), &name);
                }
            }
        }
        // POSIX ACLs live in system.* xattrs that listxattr does not always
        // report; try them explicitly.
        for acl in ["system.posix_acl_access", "system.posix_acl_default"] {
            if let Ok(name) = CString::new(acl) {
                copy_one_xattr(from.as_ptr(), to.as_ptr(), &name);
            }
        }
    }
}

#[cfg(target_os = "linux")]
unsafe fn copy_one_xattr(
    from: *const libc::c_char,
    to: *const libc::c_char,
    name: &std::ffi::CStr,
) {
    // SAFETY: `from`/`to` are NUL-terminated C strings owned by
    // `copy_metadata_with_xattr` and stay valid for the whole call, and `name`
    // is a live CStr. The first `getxattr` only asks for the value length with
    // a null buffer; the second fills a buffer allocated to exactly that size,
    // so the `setxattr` below passes a pointer whose length matches.
    unsafe {
        let size = libc::getxattr(from, name.as_ptr(), std::ptr::null_mut(), 0);
        if size < 0 {
            return;
        }
        let mut value = vec![0u8; size as usize];
        let read = libc::getxattr(from, name.as_ptr(), value.as_mut_ptr().cast(), value.len());
        if read < 0 {
            return;
        }
        value.truncate(read as usize);
        let _ = libc::setxattr(to, name.as_ptr(), value.as_ptr().cast(), value.len(), 0);
    }
}

/// Write `bytes` through a sibling temp file and rename it into place, so an
/// interrupted write can never truncate the file it replaces.
///
/// A symlinked target is resolved first so the link survives and its target is
/// rewritten; read-only targets are refused instead of being silently
/// replaced. Extended attributes and ACLs are not copied.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let path = match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => std::fs::canonicalize(path)?,
        _ => path.to_path_buf(),
    };
    let path = path.as_path();
    if let Ok(metadata) = std::fs::metadata(path)
        && metadata.permissions().readonly()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the file is read-only",
        ));
    }
    path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no file name")
    })?;
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    // Keep the temp name short: embedding the target's name made a legal
    // near-NAME_MAX file impossible to save (`.{name}.{pid}.{n}.tmp` > 255).
    let temp = directory.join(format!(
        ".picviewer-{}-{}.tmp",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        // Keep the original's mode; File::create would otherwise reset it.
        if let Ok(metadata) = std::fs::metadata(path) {
            let _ = std::fs::set_permissions(&temp, metadata.permissions());
            copy_file_metadata(path, &temp);
        }
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    #[cfg(unix)]
    fn set_test_xattr(path: &std::path::Path, name: &str, value: &[u8]) -> bool {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};

        let (Ok(path), Ok(name)) = (
            CString::new(path.as_os_str().as_bytes()),
            CString::new(name),
        ) else {
            return false;
        };
        #[cfg(target_os = "macos")]
        let result = unsafe {
            libc::setxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
                0,
            )
        };
        #[cfg(not(target_os = "macos"))]
        let result = unsafe {
            libc::setxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
            )
        };
        result == 0
    }

    #[cfg(unix)]
    fn get_test_xattr(path: &std::path::Path, name: &str) -> Option<Vec<u8>> {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};

        let (Ok(path), Ok(name)) = (
            CString::new(path.as_os_str().as_bytes()),
            CString::new(name),
        ) else {
            return None;
        };
        #[cfg(target_os = "macos")]
        let size =
            unsafe { libc::getxattr(path.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0, 0, 0) };
        #[cfg(not(target_os = "macos"))]
        let size = unsafe { libc::getxattr(path.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0) };
        if size < 0 {
            return None;
        }
        let mut value = vec![0u8; size as usize];
        #[cfg(target_os = "macos")]
        let read = unsafe {
            libc::getxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
                0,
                0,
            )
        };
        #[cfg(not(target_os = "macos"))]
        let read = unsafe {
            libc::getxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
            )
        };
        if read < 0 {
            return None;
        }
        value.truncate(read as usize);
        Some(value)
    }

    fn sample() -> RgbaImage {
        RgbaImage::from_pixel(3, 2, Rgba([10, 20, 30, 255]))
    }

    #[test]
    fn encodes_supported_formats() {
        for format in EXPORT_FORMATS {
            let options = ExportOptions {
                format,
                ..ExportOptions::default()
            };
            let bytes = encode_rgba(&sample(), options).expect("format should encode");
            let decoded =
                image::load_from_memory_with_format(&bytes, format).expect("bytes should decode");
            assert_eq!((decoded.width(), decoded.height()), (3, 2));
        }
    }

    #[test]
    fn rejects_unsupported_formats() {
        let options = ExportOptions {
            format: ImageFormat::Bmp,
            ..ExportOptions::default()
        };
        assert!(encode_rgba(&sample(), options).is_err());
    }

    #[test]
    fn embeds_the_supplied_color_profile() {
        use image::ImageDecoder as _;

        let icc = b"test-color-profile".to_vec();
        for format in EXPORT_FORMATS {
            let options = ExportOptions {
                format,
                icc: Some(icc.clone()),
                ..ExportOptions::default()
            };
            let bytes = encode_rgba(&sample(), options).expect("format should encode");
            let mut decoder = image::ImageReader::with_format(Cursor::new(&bytes), format)
                .into_decoder()
                .expect("bytes should decode");
            let embedded = decoder.icc_profile().expect("profile should be readable");
            assert_eq!(embedded.as_deref(), Some(icc.as_slice()), "{format:?}");
        }
    }

    #[test]
    fn extension_follows_the_format() {
        assert_eq!(
            with_extension(Path::new("a.backup"), ImageFormat::Png),
            PathBuf::from("a.png")
        );
        assert_eq!(
            with_extension(Path::new("a.png"), ImageFormat::Jpeg),
            PathBuf::from("a.jpg")
        );
    }

    #[test]
    fn scaling_keeps_the_aspect_ratio() {
        let scaled = scale_rgba(&sample(), 200);
        assert_eq!(scaled.dimensions(), (6, 4));
        let scaled = scale_rgba(&sample(), 50);
        assert_eq!(scaled.dimensions(), (1, 1));
        let same = scale_rgba(&sample(), 100);
        assert_eq!(same.dimensions(), (3, 2));
    }

    #[test]
    fn atomic_write_replaces_the_file_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!(
            "picviewer-write-atomic-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("image.png");
        std::fs::write(&path, b"old").unwrap();

        write_atomic(&path, b"new").unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("image.png")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_failure_leaves_the_original_untouched() {
        let dir = std::env::temp_dir().join(format!(
            "picviewer-write-atomic-fail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("image.png");
        std::fs::write(&path, b"old").unwrap();

        // A directory in place of the temp file makes the rename fail.
        assert!(write_atomic(&path.join("child"), b"new").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "picviewer-write-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn atomic_write_rewrites_the_symlink_target() {
        let dir = temp_dir("atomic-symlink");
        let target = dir.join("real.png");
        std::fs::write(&target, b"old").unwrap();
        let link = dir.join("link.png");

        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&target, &link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&target, &link).is_ok();
        #[cfg(not(any(unix, windows)))]
        let linked = false;

        if !linked {
            // Windows without developer mode cannot create symlinks; unix
            // still covers the behaviour in this same test.
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        }

        write_atomic(&link, b"new").unwrap();

        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the link itself should survive"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_preserves_extended_attributes() {
        let dir = temp_dir("atomic-xattr");
        let path = dir.join("image.png");
        std::fs::write(&path, b"old").unwrap();
        let name = "user.picviewer.test";
        if !set_test_xattr(&path, name, b"kept") {
            // Filesystem without xattr support; nothing to verify.
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        write_atomic(&path, b"new").unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(
            get_test_xattr(&path, name).as_deref(),
            Some(b"kept".as_slice())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn copy_file_metadata_carries_extended_attributes() {
        let dir = temp_dir("copy-meta");
        let from = dir.join("source.png");
        let to = dir.join("target.png");
        std::fs::write(&from, b"source").unwrap();
        std::fs::write(&to, b"target").unwrap();
        let name = "user.picviewer.copy";
        if !set_test_xattr(&from, name, b"tag") {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        copy_file_metadata(&from, &to);

        assert_eq!(
            get_test_xattr(&to, name).as_deref(),
            Some(b"tag".as_slice())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_refuses_read_only_files() {
        let dir = temp_dir("atomic-readonly");
        let path = dir.join("locked.png");
        std::fs::write(&path, b"old").unwrap();
        let original = std::fs::metadata(&path).unwrap().permissions();
        let mut locked = original.clone();
        locked.set_readonly(true);
        std::fs::set_permissions(&path, locked).unwrap();

        let error = write_atomic(&path, b"new").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read(&path).unwrap(), b"old");

        std::fs::set_permissions(&path, original).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_handles_names_near_the_name_max_limit() {
        let dir = temp_dir("atomic-long-name");
        // 248 bytes is a legal file name on APFS/ext4/NTFS (255-byte limit);
        // embedding it in the old temp name pushed the temp path over the cap.
        let name = format!("{}.png", "a".repeat(244));
        assert_eq!(name.len(), 248);
        let path = dir.join(&name);
        std::fs::write(&path, b"old").unwrap();

        write_atomic(&path, b"new").unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from(&name)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
