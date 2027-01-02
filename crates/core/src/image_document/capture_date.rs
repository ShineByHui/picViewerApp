//! Fast capture-time (EXIF `DateTimeOriginal`) lookup for folder sorting.
//!
//! Sorting by date taken needs one timestamp per file without decoding pixels
//! or loading whole images. Each supported container is inspected through
//! small bounded reads for its embedded EXIF chunk:
//!
//! - JPEG: APP1 segments before the scan data;
//! - PNG: the `eXIf` chunk before `IDAT`;
//! - WebP: the `EXIF` RIFF chunk;
//! - TIFF: the IFD near the start of the file;
//! - HEIF: walk the top-level boxes to `meta`, read only the `iinf`/`iloc`
//!   tables and the Exif item's extents (never the image data).
//!
//! Other formats (AVIF, JXL, JP2, SVG, GIF) return `None`; the folder sort
//! then falls back to the file's modification time.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use super::detect::is_heic;
use super::photo::capture_time_from_exif;

/// Largest embedded EXIF payload read into memory.
const MAX_EXIF_BYTES: usize = 256 * 1024;
/// Largest prefix read for formats whose IFD sits near the start (TIFF).
const MAX_PREFIX_BYTES: usize = 256 * 1024;
/// Largest HEIF `meta` box read into memory to locate the Exif item.
const MAX_META_BYTES: usize = 1024 * 1024;
/// Bound on container segments/chunks visited, so a malformed file cannot
/// keep the scanner spinning.
const MAX_SEGMENTS: usize = 4096;
/// Bound on top-level HEIF boxes walked before giving up.
const MAX_TOP_LEVEL_BOXES: usize = 64;
/// Bound on items/extents parsed from HEIF tables.
const MAX_ITEMS: usize = 4096;
/// Bound on Exif items tried per HEIF file.
const MAX_EXIF_ITEMS: usize = 8;

/// EXIF capture time for `path`, in epoch seconds, or `None` when the file has
/// no usable `DateTimeOriginal` (or its format is not inspected).
pub(crate) fn capture_time(path: &Path) -> Option<i64> {
    let mut file = File::open(path).ok()?;
    let mut prefix = [0u8; 12];
    let read = read_up_to(&mut file, &mut prefix);
    if read < 2 {
        return None;
    }
    if prefix[..2] == [0xFF, 0xD8] {
        return jpeg_capture_time(&mut file);
    }
    if read >= 8 && prefix[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return png_capture_time(&mut file);
    }
    if read >= 12 && &prefix[..4] == b"RIFF" && &prefix[8..12] == b"WEBP" {
        return webp_capture_time(&mut file);
    }
    if read >= 4 && (&prefix[..4] == b"II*\0" || &prefix[..4] == b"MM\0*") {
        return tiff_capture_time(&mut file);
    }
    if read >= 12 && &prefix[4..8] == b"ftyp" {
        let brand: [u8; 4] = prefix[8..12].try_into().ok()?;
        let heif_brand = matches!(
            &brand,
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"hevm" | b"hevs"
        );
        // `mif1` is shared with AVIF, so let the extension decide that case.
        if heif_brand || is_heic(path) {
            return heif_capture_time(path);
        }
    }
    None
}

fn read_up_to(file: &mut File, buf: &mut [u8]) -> usize {
    let mut read = 0;
    while read < buf.len() {
        match file.read(&mut buf[read..]) {
            Ok(0) | Err(_) => break,
            Ok(count) => read += count,
        }
    }
    read
}

fn jpeg_capture_time(file: &mut File) -> Option<i64> {
    file.seek(SeekFrom::Start(2)).ok()?;
    for _ in 0..MAX_SEGMENTS {
        let mut marker = [0u8; 2];
        file.read_exact(&mut marker).ok()?;
        if marker[0] != 0xFF {
            return None;
        }
        let mut code = marker[1];
        // Skip fill 0xFF bytes between segments.
        while code == 0xFF {
            file.read_exact(&mut marker[..1]).ok()?;
            code = marker[0];
        }
        match code {
            0x01 | 0xD0..=0xD8 => continue,
            // Scan data or end of image: no metadata follows.
            0xD9 | 0xDA => return None,
            _ => {}
        }
        let mut length = [0u8; 2];
        file.read_exact(&mut length).ok()?;
        let length = usize::from(u16::from_be_bytes(length));
        if length < 2 {
            return None;
        }
        let body = length - 2;
        if code == 0xE1 && body <= MAX_EXIF_BYTES {
            let mut payload = vec![0u8; body];
            file.read_exact(&mut payload).ok()?;
            if payload.starts_with(b"Exif\0\0")
                && let Some(time) = capture_time_from_exif(&payload)
            {
                return Some(time);
            }
        } else {
            let next = file.stream_position().ok()?.checked_add(body as u64)?;
            file.seek(SeekFrom::Start(next)).ok()?;
        }
    }
    None
}

fn png_capture_time(file: &mut File) -> Option<i64> {
    file.seek(SeekFrom::Start(8)).ok()?;
    for _ in 0..MAX_SEGMENTS {
        let mut header = [0u8; 8];
        file.read_exact(&mut header).ok()?;
        let length = u32::from_be_bytes(header[..4].try_into().ok()?) as u64;
        let kind = &header[4..8];
        if kind == b"eXIf" {
            if length == 0 || length > MAX_EXIF_BYTES as u64 {
                return None;
            }
            let mut payload = vec![0u8; length as usize];
            file.read_exact(&mut payload).ok()?;
            return capture_time_from_exif(&payload);
        }
        if kind == b"IDAT" || kind == b"IEND" {
            return None;
        }
        // Skip chunk data and its CRC.
        let next = file
            .stream_position()
            .ok()?
            .checked_add(length)?
            .checked_add(4)?;
        file.seek(SeekFrom::Start(next)).ok()?;
    }
    None
}

fn webp_capture_time(file: &mut File) -> Option<i64> {
    file.seek(SeekFrom::Start(12)).ok()?;
    for _ in 0..MAX_SEGMENTS {
        let mut header = [0u8; 8];
        file.read_exact(&mut header).ok()?;
        let kind = &header[..4];
        let size = u64::from(u32::from_le_bytes(header[4..8].try_into().ok()?));
        if kind == b"EXIF" {
            if size == 0 || size > MAX_EXIF_BYTES as u64 {
                return None;
            }
            let mut payload = vec![0u8; size as usize];
            file.read_exact(&mut payload).ok()?;
            return capture_time_from_exif(&payload);
        }
        // Chunks are padded to an even size.
        let padded = size.checked_add(size & 1)?;
        let next = file.stream_position().ok()?.checked_add(padded)?;
        file.seek(SeekFrom::Start(next)).ok()?;
    }
    None
}

fn tiff_capture_time(file: &mut File) -> Option<i64> {
    file.seek(SeekFrom::Start(0)).ok()?;
    let length = file.metadata().ok()?.len();
    let length = usize::try_from(length.min(MAX_PREFIX_BYTES as u64)).ok()?;
    let mut prefix = vec![0u8; length];
    let read = read_up_to(file, &mut prefix);
    prefix.truncate(read);
    capture_time_from_exif(&prefix)
}

fn heif_capture_time(path: &Path) -> Option<i64> {
    let mut file = File::open(path).ok()?;
    heif_exif_capture_time(&mut file)
}

/// Read only the HEIF boxes needed to locate the Exif item: walk top-level
/// box headers to `meta`, parse its `iinf` (item types) and `iloc` (item
/// extents), then seek straight to the Exif payload. A 4 MB HEIC therefore
/// costs only the meta table plus the Exif item, not the whole image.
fn heif_exif_capture_time(file: &mut File) -> Option<i64> {
    let file_len = file.metadata().ok()?.len();
    let mut offset = 0u64;
    let mut meta_range = None;
    for _ in 0..MAX_TOP_LEVEL_BOXES {
        if offset.checked_add(8)? > file_len {
            break;
        }
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut header = [0u8; 8];
        file.read_exact(&mut header).ok()?;
        let size32 = u32::from_be_bytes(header[..4].try_into().ok()?);
        let kind: [u8; 4] = header[4..8].try_into().ok()?;
        let (header_len, box_size) = match size32 {
            // Size 0 means "extends to end of file".
            0 => (8u64, file_len.saturating_sub(offset)),
            1 => {
                let mut extended = [0u8; 8];
                file.read_exact(&mut extended).ok()?;
                (16u64, u64::from_be_bytes(extended))
            }
            n => (8u64, u64::from(n)),
        };
        if box_size < header_len {
            return None;
        }
        let box_end = offset.checked_add(box_size)?;
        if box_end > file_len {
            return None;
        }
        if &kind == b"meta" {
            let body_start = offset.checked_add(header_len)?;
            let body_len = usize::try_from(box_end.checked_sub(body_start)?).ok()?;
            if !(4..=MAX_META_BYTES).contains(&body_len) {
                return None;
            }
            meta_range = Some((body_start, body_len));
            break;
        }
        if box_end <= offset {
            return None;
        }
        offset = box_end;
    }
    let (body_start, body_len) = meta_range?;
    file.seek(SeekFrom::Start(body_start)).ok()?;
    let mut meta = vec![0u8; body_len];
    file.read_exact(&mut meta).ok()?;
    // `meta` is a full box: version/flags followed by child boxes.
    let children = meta.get(4..)?;
    let mut exif_ids = Vec::new();
    let mut locations: Option<HashMap<u32, IlocEntry>> = None;
    let mut idat: Option<(usize, usize)> = None;
    let mut position = 0usize;
    while children.len().saturating_sub(position) >= 8 {
        let (kind, content_start, content_end, next) = box_at(children, position)?;
        let body = children.get(content_start..content_end)?;
        match &kind {
            b"iinf" => {
                parse_iinf(body, &mut exif_ids)?;
            }
            b"iloc" => locations = Some(parse_iloc(body)?),
            b"idat" => idat = Some((content_start, content_end)),
            _ => {}
        }
        if next <= position {
            return None;
        }
        position = next;
    }
    let locations = locations?;
    for item_id in exif_ids.into_iter().take(MAX_EXIF_ITEMS) {
        let Some(entry) = locations.get(&item_id) else {
            continue;
        };
        let Some(payload) = read_iloc_item(file, entry, children, idat) else {
            continue;
        };
        if let Some(time) = heif_exif_time(&payload) {
            return Some(time);
        }
    }
    None
}

/// Locate the child box starting at `position`: its type, content range and
/// the position of the next sibling.
fn box_at(data: &[u8], position: usize) -> Option<([u8; 4], usize, usize, usize)> {
    let header = data.get(position..position.checked_add(8)?)?;
    let size32 = u32::from_be_bytes(header[..4].try_into().ok()?);
    let kind: [u8; 4] = header[4..8].try_into().ok()?;
    let (header_len, size) = match size32 {
        0 => (8usize, data.len().saturating_sub(position)),
        1 => {
            let extended = data.get(position.checked_add(8)?..position.checked_add(16)?)?;
            let size = u64::from_be_bytes(extended.try_into().ok()?);
            (16usize, usize::try_from(size).ok()?)
        }
        n => (8usize, n as usize),
    };
    if size < header_len {
        return None;
    }
    let start = position.checked_add(header_len)?;
    let end = position.checked_add(size)?;
    if end > data.len() {
        return None;
    }
    Some((kind, start, end, end))
}

/// Bounds-checked big-endian reader over an in-memory box body.
struct SliceReader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> SliceReader<'a> {
    fn new(data: &'a [u8], position: usize) -> Self {
        Self { data, position }
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.position.checked_add(len)?;
        let slice = self.data.get(self.position..end)?;
        self.position = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_be_bytes(self.take(8)?.try_into().ok()?))
    }

    /// Small `iloc` field sizes: 0, 2, 4 or 8 bytes.
    fn sized(&mut self, size: u16) -> Option<u64> {
        match size {
            0 => Some(0),
            2 => Some(u64::from(self.u16()?)),
            4 => Some(u64::from(self.u32()?)),
            8 => self.u64(),
            _ => None,
        }
    }
}

/// Parse `iinf`/`infe` boxes and collect item ids whose type is `Exif`.
fn parse_iinf(body: &[u8], out: &mut Vec<u32>) -> Option<()> {
    if body.len() < 4 {
        return None;
    }
    let version = body[0];
    let mut reader = SliceReader::new(body, 4);
    let entry_count = if version == 0 {
        usize::from(reader.u16()?)
    } else {
        usize::try_from(reader.u32()?).ok()?
    };
    let mut position = reader.position;
    for _ in 0..entry_count.min(MAX_ITEMS) {
        if body.len().saturating_sub(position) < 8 {
            break;
        }
        let (kind, content_start, content_end, next) = box_at(body, position)?;
        if &kind == b"infe" {
            let infe = body.get(content_start..content_end)?;
            if infe.len() >= 4 && infe[0] >= 2 {
                let mut r = SliceReader::new(infe, 4);
                let item_id = if infe[0] == 2 {
                    u32::from(r.u16()?)
                } else {
                    r.u32()?
                };
                let _protection = r.u16()?;
                let item_type = r.take(4)?;
                if item_type == b"Exif" {
                    out.push(item_id);
                }
            }
        }
        if next <= position {
            return None;
        }
        position = next;
    }
    Some(())
}

struct IlocEntry {
    /// 0 = file offset, 1 = `idat` payload offset, 2 = item offset (unsupported).
    construction_method: u8,
    base_offset: u64,
    extents: Vec<(u64, u64)>,
}

/// Parse an `iloc` body into item id -> extents (ISO/IEC 14496-12 8.11.3).
fn parse_iloc(body: &[u8]) -> Option<HashMap<u32, IlocEntry>> {
    let mut reader = SliceReader::new(body, 0);
    let version = reader.u8()?;
    reader.take(3)?;
    let sizes = reader.u16()?;
    let offset_size = (sizes >> 12) & 0xF;
    let length_size = (sizes >> 8) & 0xF;
    let base_offset_size = (sizes >> 4) & 0xF;
    let index_size = if version == 1 || version == 2 {
        sizes & 0xF
    } else {
        0
    };
    let item_count = if version < 2 {
        u32::from(reader.u16()?)
    } else {
        reader.u32()?
    };
    let mut entries = HashMap::new();
    for _ in 0..item_count.min(MAX_ITEMS as u32) {
        let item_id = if version < 2 {
            u32::from(reader.u16()?)
        } else {
            reader.u32()?
        };
        let construction_method = if version == 1 || version == 2 {
            let method = (reader.u16()? & 0xF) as u8;
            if method > 2 {
                return None;
            }
            method
        } else {
            0
        };
        let _data_reference = reader.u16()?;
        let base_offset = reader.sized(base_offset_size)?;
        let extent_count = reader.u16()?;
        let mut extents = Vec::new();
        for _ in 0..extent_count.min(MAX_ITEMS as u16) {
            if index_size > 0 {
                let _extent_index = reader.sized(index_size)?;
            }
            let offset = reader.sized(offset_size)?;
            let length = reader.sized(length_size)?;
            extents.push((offset, length));
        }
        entries.insert(
            item_id,
            IlocEntry {
                construction_method,
                base_offset,
                extents,
            },
        );
    }
    Some(entries)
}

/// Read one item's bytes from its `iloc` extents, capping the total so a
/// malformed extent cannot make us pull in a huge range.
fn read_iloc_item(
    file: &mut File,
    entry: &IlocEntry,
    children: &[u8],
    idat: Option<(usize, usize)>,
) -> Option<Vec<u8>> {
    if entry.construction_method == 2 {
        return None;
    }
    let mut payload = Vec::new();
    for &(offset, length) in &entry.extents {
        let start = entry.base_offset.checked_add(offset)?;
        let length = usize::try_from(length).ok()?;
        if length == 0 {
            continue;
        }
        if payload.len().checked_add(length)? > MAX_EXIF_BYTES {
            return None;
        }
        match entry.construction_method {
            0 => {
                file.seek(SeekFrom::Start(start)).ok()?;
                let old_len = payload.len();
                payload.resize(old_len + length, 0);
                file.read_exact(&mut payload[old_len..]).ok()?;
            }
            1 => {
                let (idat_start, idat_end) = idat?;
                let idat_body = children.get(idat_start..idat_end)?;
                let start = usize::try_from(start).ok()?;
                let end = start.checked_add(length)?;
                payload.extend_from_slice(idat_body.get(start..end)?);
            }
            _ => return None,
        }
    }
    Some(payload)
}

/// HEIF stores an Exif item as a 4-byte offset to the TIFF header (older files
/// store the TIFF data directly). Accept both, then reuse the TIFF parser.
fn heif_exif_time(payload: &[u8]) -> Option<i64> {
    let is_tiff = |bytes: &[u8]| bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*");
    let tiff = if is_tiff(payload) {
        payload
    } else {
        let offset =
            usize::try_from(u32::from_be_bytes(payload.get(..4)?.try_into().ok()?)).ok()?;
        payload.get(4..)?.get(offset..)?
    };
    if !is_tiff(tiff) {
        return None;
    }
    capture_time_from_exif(tiff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

    struct TempFile(PathBuf);

    impl TempFile {
        fn new(extension: &str, contents: &[u8]) -> Self {
            let path = std::env::temp_dir().join(format!(
                "picviewer-capture-date-{}-{}.{extension}",
                std::process::id(),
                NEXT_FILE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::write(&path, contents).unwrap();
            Self(path)
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    /// Minimal little-endian TIFF carrying only `DateTimeOriginal`.
    fn tiff_fixture(date: &str) -> Vec<u8> {
        let text = format!("{date}\0");
        let text = text.as_bytes();
        let mut data = Vec::new();
        data.extend_from_slice(b"II");
        data.extend_from_slice(&42u16.to_le_bytes());
        data.extend_from_slice(&8u32.to_le_bytes());
        // IFD0 at 8: one entry (Exif IFD pointer) + next pointer.
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&0x8769u16.to_le_bytes());
        data.extend_from_slice(&4u16.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&26u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        // Exif IFD at 26: one entry (DateTimeOriginal) + next pointer.
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&0x9003u16.to_le_bytes());
        data.extend_from_slice(&2u16.to_le_bytes());
        data.extend_from_slice(&(text.len() as u32).to_le_bytes());
        data.extend_from_slice(&44u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(text);
        data
    }

    fn jpeg_fixture(date: &str) -> Vec<u8> {
        let mut exif = Vec::from(&b"Exif\0\0"[..]);
        exif.extend_from_slice(&tiff_fixture(date));
        let mut data = vec![0xFF, 0xD8];
        data.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x10]);
        data.extend_from_slice(&[0u8; 14]);
        data.extend_from_slice(&[0xFF, 0xE1]);
        data.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        data.extend_from_slice(&exif);
        data.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02]);
        data
    }

    fn png_fixture(date: &str) -> Vec<u8> {
        let tiff = tiff_fixture(date);
        let mut data = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        data.extend_from_slice(&(tiff.len() as u32).to_be_bytes());
        data.extend_from_slice(b"eXIf");
        data.extend_from_slice(&tiff);
        data.extend_from_slice(&[0u8; 4]);
        data
    }

    fn webp_fixture(date: &str) -> Vec<u8> {
        let tiff = tiff_fixture(date);
        let mut data = Vec::from(&b"RIFF"[..]);
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(b"WEBP");
        // Image data chunk precedes EXIF in extended WebP files.
        data.extend_from_slice(b"VP8 ");
        data.extend_from_slice(&4u32.to_le_bytes());
        data.extend_from_slice(&[0u8; 4]);
        data.extend_from_slice(b"EXIF");
        data.extend_from_slice(&(tiff.len() as u32).to_le_bytes());
        data.extend_from_slice(&tiff);
        if tiff.len() % 2 == 1 {
            data.push(0);
        }
        data
    }

    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + body.len());
        out.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    fn full_box(kind: &[u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
        let mut content = Vec::with_capacity(4 + body.len());
        content.push(version);
        content.extend_from_slice(&[0, 0, 0]);
        content.extend_from_slice(body);
        mp4_box(kind, &content)
    }

    fn iinf_box() -> Vec<u8> {
        let mut infe = Vec::new();
        infe.extend_from_slice(&1u16.to_be_bytes()); // item_id
        infe.extend_from_slice(&0u16.to_be_bytes()); // protection
        infe.extend_from_slice(b"Exif");
        let mut body = Vec::new();
        body.extend_from_slice(&1u16.to_be_bytes()); // entry_count
        body.extend_from_slice(&full_box(b"infe", 2, &infe));
        full_box(b"iinf", 0, &body)
    }

    fn iloc_box(version: u8, method: u16, offset: u32, length: u32) -> Vec<u8> {
        let mut body = Vec::new();
        // offset_size 4, length_size 4, base_offset_size 0, index_size 0.
        body.extend_from_slice(&0x4400u16.to_be_bytes());
        if version < 2 {
            body.extend_from_slice(&1u16.to_be_bytes());
            body.extend_from_slice(&1u16.to_be_bytes());
        } else {
            body.extend_from_slice(&1u32.to_be_bytes());
            body.extend_from_slice(&1u32.to_be_bytes());
        }
        if version == 1 || version == 2 {
            body.extend_from_slice(&method.to_be_bytes());
        }
        body.extend_from_slice(&0u16.to_be_bytes()); // data_reference_index
        body.extend_from_slice(&1u16.to_be_bytes()); // extent_count
        body.extend_from_slice(&offset.to_be_bytes());
        body.extend_from_slice(&length.to_be_bytes());
        full_box(b"iloc", version, &body)
    }

    /// Exif item payload: 4-byte offset (6) -> `Exif\0\0` -> TIFF.
    fn heif_exif_payload(date: &str) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&6u32.to_be_bytes());
        payload.extend_from_slice(b"Exif\0\0");
        payload.extend_from_slice(&tiff_fixture(date));
        payload
    }

    /// Minimal HEIC container with one Exif item. `in_idat` picks construction
    /// method 1 (item bytes in `idat`) vs method 0 (offset in `mdat`).
    fn heic_fixture(date: &str, in_idat: bool) -> Vec<u8> {
        let payload = heif_exif_payload(date);
        let ftyp = mp4_box(b"ftyp", b"heic\0\0\0\0mif1heic");
        if in_idat {
            let mut children = iinf_box();
            children.extend_from_slice(&iloc_box(1, 1, 0, payload.len() as u32));
            children.extend_from_slice(&mp4_box(b"idat", &payload));
            let meta = full_box(b"meta", 0, &children);
            let mut file = ftyp;
            file.extend_from_slice(&meta);
            return file;
        }
        // Build meta once to learn its size, then point iloc at the Exif bytes
        // inside the following mdat box.
        let sizes = |offset: u32| {
            let mut children = iinf_box();
            children.extend_from_slice(&iloc_box(0, 0, offset, payload.len() as u32));
            full_box(b"meta", 0, &children)
        };
        let placeholder = sizes(0);
        let payload_offset = (ftyp.len() + placeholder.len() + 8) as u32;
        let meta = sizes(payload_offset);
        assert_eq!(meta.len(), placeholder.len());
        let mdat = mp4_box(b"mdat", &payload);
        let mut file = ftyp;
        file.extend_from_slice(&meta);
        file.extend_from_slice(&mdat);
        file
    }

    // 2001-02-03 04:05:06 as UTC.
    const EXPECTED: i64 = 981_173_106;

    #[test]
    fn reads_date_from_supported_containers() {
        let files = [
            TempFile::new("jpg", &jpeg_fixture("2001:02:03 04:05:06")),
            TempFile::new("png", &png_fixture("2001:02:03 04:05:06")),
            TempFile::new("webp", &webp_fixture("2001:02:03 04:05:06")),
            TempFile::new("tif", &tiff_fixture("2001:02:03 04:05:06")),
            TempFile::new("heic", &heic_fixture("2001:02:03 04:05:06", false)),
            TempFile::new("heic", &heic_fixture("2001:02:03 04:05:06", true)),
        ];
        for file in &files {
            assert_eq!(
                capture_time(&file.0),
                Some(EXPECTED),
                "{}",
                file.0.display()
            );
        }
    }

    #[test]
    fn heif_falls_back_when_meta_or_tables_are_missing() {
        // ftyp alone, no meta box.
        let bare = TempFile::new("heic", &mp4_box(b"ftyp", b"heic\0\0\0\0mif1heic"));
        assert_eq!(capture_time(&bare.0), None);
        // Truncated meta box.
        let mut broken = mp4_box(b"ftyp", b"heic\0\0\0\0mif1heic");
        broken.extend_from_slice(&[0, 0, 0, 40, b'm', b'e', b't', b'a', 0, 0, 0, 0]);
        let broken = TempFile::new("heic", &broken);
        assert_eq!(capture_time(&broken.0), None);
    }

    #[test]
    fn missing_or_unknown_files_have_no_capture_time() {
        let plain = TempFile::new("jpg", &[0xFF, 0xD8, 0xFF, 0xD9]);
        assert_eq!(capture_time(&plain.0), None);
        let text = TempFile::new("jpg", b"not an image");
        assert_eq!(capture_time(&text.0), None);
        let missing = std::env::temp_dir().join("picviewer-capture-date-missing.jpg");
        let _ = fs::remove_file(&missing);
        assert_eq!(capture_time(&missing), None);
    }
}
