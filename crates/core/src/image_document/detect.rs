use super::*;

/// MIME type for an `image` crate format. SVG is handled by the caller
/// through `mime_guess` because the image crate has no SVG variant.
pub fn format_mime(format: ImageFormat) -> Option<&'static str> {
    match format {
        ImageFormat::Png => Some("image/png"),
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Gif => Some("image/gif"),
        ImageFormat::WebP => Some("image/webp"),
        ImageFormat::Tiff => Some("image/tiff"),
        ImageFormat::Bmp => Some("image/bmp"),
        ImageFormat::Ico => Some("image/x-icon"),
        ImageFormat::Pnm => Some("image/x-portable-anymap"),
        ImageFormat::Tga => Some("image/x-tga"),
        ImageFormat::Hdr => Some("image/vnd.radiance"),
        ImageFormat::OpenExr => Some("image/x-exr"),
        ImageFormat::Farbfeld => Some("image/x-farbfeld"),
        ImageFormat::Qoi => Some("image/qoi"),
        _ => None,
    }
}
pub(crate) const JXL_EXTENSIONS: &[&str] = &["jxl"];
pub(crate) const JP2_EXTENSIONS: &[&str] = &["jp2", "j2k", "j2c", "jpf", "jpx"];
pub(crate) const HEIC_EXTENSIONS: &[&str] = &["heic", "heics", "heif", "heifs", "hif"];
pub(crate) const AVIF_EXTENSIONS: &[&str] = &["avif"];
pub(crate) fn extension_matches(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            extensions
                .iter()
                .any(|candidate| extension.eq_ignore_ascii_case(candidate))
        })
        .unwrap_or(false)
}
pub(crate) fn is_jxl(path: &Path) -> bool {
    extension_matches(path, JXL_EXTENSIONS)
}
pub(crate) fn is_jp2(path: &Path) -> bool {
    extension_matches(path, JP2_EXTENSIONS)
}
pub(crate) fn is_heic(path: &Path) -> bool {
    extension_matches(path, HEIC_EXTENSIONS)
}
pub(crate) fn is_avif(path: &Path) -> bool {
    extension_matches(path, AVIF_EXTENSIONS)
}
pub(crate) fn special_mime(path: &Path) -> Option<&'static str> {
    if is_jxl(path) {
        Some("image/jxl")
    } else if is_jp2(path) {
        Some("image/jp2")
    } else if is_heic(path) {
        Some("image/heic")
    } else if is_avif(path) {
        Some("image/avif")
    } else {
        None
    }
}
/// Every extension the viewer accepts. This is the single source for the open
/// dialog filter and the installer associations; `is_image_path` stays the
/// runtime authority, and the tests below walk both so a format cannot be
/// added to one list and forgotten in another.
///
/// `.pfm` is deliberately absent: `image` has no PFM decoder, so associating it
/// would advertise a format the viewer cannot open. `.dds` is absent for the
/// same reason: `image` maps the extension but reports the codec as
/// write-only, so `is_image_path` rejects it.
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "jpe", "jfi", "jfif", "gif", "webp", "tif", "tiff", "bmp", "ico", "pnm",
    "pbm", "pgm", "ppm", "pam", "tga", "hdr", "exr", "ff", "qoi", "svg", "svgz", "jxl", "jp2",
    "j2k", "j2c", "jpf", "jpx", "heic", "heics", "heif", "heifs", "hif", "avif",
];

/// Recognized image extensions: `image` codecs, SVG, and the pure-Rust
/// HEIC/JP2/JXL/AVIF decoders.
pub fn is_image_path(path: &Path) -> bool {
    if is_jxl(path) || is_jp2(path) || is_heic(path) || is_avif(path) {
        return true;
    }
    let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    if is_svg(path) {
        return true;
    }
    // JPEG extensions the `image` crate does not map by itself.
    if extension.eq_ignore_ascii_case("jpe") || extension.eq_ignore_ascii_case("jfi") {
        return true;
    }
    image::ImageFormat::from_extension(extension)
        .map(|format| format.reading_enabled())
        .unwrap_or(false)
}
pub(crate) fn is_svg(path: &Path) -> bool {
    // `.svgz` is gzip-compressed SVG; usvg inflates it in `Tree::from_data`.
    extension_matches(path, &["svg", "svgz"])
}
/// Identify a supported image from its signature alone.
///
/// Used to validate downloaded data before writing it to a temporary file, and
/// to pick a sensible file extension from the bytes rather than the server's
/// `Content-Type`.
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&PNG_SIGNATURE) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    if bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    if bytes.starts_with(&[0x49, 0x49, 0x2A, 0x00]) || bytes.starts_with(&[0x4D, 0x4D, 0x00, 0x2A])
    {
        return Some("image/tiff");
    }
    if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        return Some("image/x-icon");
    }
    if bytes.starts_with(b"qoif") {
        return Some("image/qoi");
    }
    if bytes.starts_with(b"farbfeld") {
        return Some("image/x-farbfeld");
    }
    if bytes.starts_with(b"#?RADIANCE") || bytes.starts_with(b"#?RGBE") {
        return Some("image/vnd.radiance");
    }
    if bytes.starts_with(&[0x76, 0x2F, 0x31, 0x01]) {
        return Some("image/x-exr");
    }
    if bytes.len() >= 2 && bytes[0] == b'P' && (b'1'..=b'6').contains(&bytes[1]) {
        return Some("image/x-portable-anymap");
    }
    if bytes.len() >= 12 && bytes.get(4..8) == Some(b"ftyp") {
        let brand = &bytes[8..12];
        return match brand {
            b"avif" | b"avis" => Some("image/avif"),
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" => Some("image/heic"),
            _ => None,
        };
    }
    // JPEG 2000 signature box.
    if bytes.starts_with(&[0x00, 0x00, 0x00, 0x0C, b'j', b'P', b' ', b' ']) {
        return Some("image/jp2");
    }
    // JPEG XL: bare codestream or container box.
    if bytes.starts_with(&[0xFF, 0x0A]) {
        return Some("image/jxl");
    }
    if bytes.len() >= 12 && bytes.get(4..8) == Some(b"JXL ") {
        return Some("image/jxl");
    }
    // SVG arrives as text.
    let head = &bytes[..bytes.len().min(1024)];
    if let Ok(text) = std::str::from_utf8(head) {
        let lower = text
            .trim_start_matches('\u{feff}')
            .trim_start()
            .to_ascii_lowercase();
        if lower.starts_with("<svg") || (lower.starts_with("<?xml") && lower.contains("<svg")) {
            return Some("image/svg+xml");
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sample(extension: &str) -> PathBuf {
        PathBuf::from(format!("sample.{extension}"))
    }

    #[test]
    fn every_listed_extension_is_recognized() {
        let rejected: Vec<&str> = SUPPORTED_EXTENSIONS
            .iter()
            .copied()
            .filter(|extension| !is_image_path(&sample(extension)))
            .collect();
        assert!(
            rejected.is_empty(),
            "listed but is_image_path rejects: {rejected:?}"
        );
    }

    #[test]
    fn dialog_filter_is_the_shared_list() {
        assert_eq!(
            crate::platform::IMAGE_EXTENSIONS,
            SUPPORTED_EXTENSIONS,
            "the open dialog must use SUPPORTED_EXTENSIONS, not a second table"
        );
    }

    #[test]
    fn windows_installer_only_associates_supported_extensions() {
        let installer = include_str!("../../../../scripts/picViewerApp.iss");
        let mut checked = 0;
        for line in installer.lines() {
            for extension in installer_extensions(line) {
                assert!(
                    SUPPORTED_EXTENSIONS.contains(&extension),
                    "the installer associates .{extension}, which the dialog filter omits"
                );
                assert!(
                    is_image_path(&sample(extension)),
                    "the installer associates .{extension}, which the viewer cannot open"
                );
                checked += 1;
            }
        }
        // The OpenWithProgids block and the Capabilities block each list the
        // full set, so one unmaintained copy shows up here.
        assert!(
            checked >= 60,
            "expected the installer to list the full extension set twice, saw {checked}"
        );
    }

    /// Extensions declared by one `.iss` line, in either of the two forms:
    /// `SOFTWARE\Classes\.png\OpenWithProgids`, and
    /// `Capabilities\FileAssociations` with `ValueName: ".png"`.
    fn installer_extensions(line: &str) -> Vec<&str> {
        let mut extensions = Vec::new();
        if let Some(rest) = line.split("SOFTWARE\\Classes\\.").nth(1)
            && let Some(extension) = rest.split('\\').next()
            && !extension.is_empty()
        {
            extensions.push(extension);
        }
        if line.contains("FileAssociations")
            && let Some(rest) = line.split("ValueName: \"").nth(1)
            && let Some(name) = rest.split('"').next()
            && let Some(extension) = name.strip_prefix('.')
            && !extension.is_empty()
        {
            extensions.push(extension);
        }
        extensions
    }

    /// MIME types the Linux desktop entry may advertise, with the extensions
    /// that justify each one. `image/vnd-ms.dds` stays in this table on
    /// purpose: if the desktop file re-adds it, the guard below fails because
    /// `dds` is not in `SUPPORTED_EXTENSIONS`.
    const DESKTOP_MIMES: &[(&str, &[&str])] = &[
        ("image/png", &["png"]),
        ("image/apng", &["apng", "png"]),
        ("image/jpeg", &["jpg", "jpeg"]),
        ("image/gif", &["gif"]),
        ("image/webp", &["webp"]),
        ("image/svg+xml", &["svg", "svgz"]),
        ("image/bmp", &["bmp"]),
        ("image/tiff", &["tif", "tiff"]),
        ("image/x-icon", &["ico"]),
        ("image/vnd.microsoft.icon", &["ico"]),
        (
            "image/x-portable-anymap",
            &["pnm", "pbm", "pgm", "ppm", "pam"],
        ),
        ("image/x-tga", &["tga"]),
        ("image/vnd-ms.dds", &["dds"]),
        ("image/vnd.radiance", &["hdr"]),
        ("image/x-exr", &["exr"]),
        ("image/x-farbfeld", &["ff"]),
        ("image/qoi", &["qoi"]),
        ("image/heic", &["heic", "heif"]),
        ("image/heif", &["heif", "heic"]),
        ("image/avif", &["avif"]),
        ("image/jp2", &["jp2", "j2k"]),
        ("image/jxl", &["jxl"]),
    ];

    #[test]
    fn linux_desktop_only_advertises_supported_mime_types() {
        let desktop = include_str!("../../../../scripts/picviewerapp.desktop.in");
        let line = desktop
            .lines()
            .find(|line| line.starts_with("MimeType="))
            .expect("desktop entry has a MimeType line");
        let mimes: Vec<&str> = line
            .trim_start_matches("MimeType=")
            .split(';')
            .filter(|mime| !mime.is_empty())
            .collect();
        assert!(
            mimes.len() >= 15,
            "expected the full MIME set, saw {}",
            mimes.len()
        );
        for mime in mimes {
            let extensions = DESKTOP_MIMES
                .iter()
                .find_map(|(candidate, extensions)| (*candidate == mime).then_some(*extensions))
                .unwrap_or_else(|| panic!("{mime} has no extension mapping in this test"));
            assert!(
                extensions
                    .iter()
                    .any(|extension| SUPPORTED_EXTENSIONS.contains(extension)),
                "{mime} is advertised but none of {extensions:?} is supported"
            );
        }
    }
}
