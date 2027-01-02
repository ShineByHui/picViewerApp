//! A small EXIF/ICC reader for the File Info dialog, plus the export-time
//! EXIF rewrite that drops stale thumbnails.
//!
//! Only the tags the dialog shows are pulled out, so the core stays free of a
//! full metadata crate. Everything is bounds-checked because the bytes come
//! from arbitrary image files.

/// An unsigned EXIF fraction (focal length, exposure time, f-number).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rational {
    pub numerator: u32,
    pub denominator: u32,
}

impl Rational {
    pub fn value(self) -> f64 {
        self.numerator as f64 / self.denominator as f64
    }
}

/// A signed EXIF fraction (exposure bias).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignedRational {
    pub numerator: i32,
    pub denominator: i32,
}

impl SignedRational {
    pub fn value(self) -> f64 {
        self.numerator as f64 / self.denominator as f64
    }
}

/// Photo metadata that is not part of the decoded image itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PhotoMeta {
    pub date_taken: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub focal_length: Option<Rational>,
    pub focal_length_35mm: Option<u32>,
    pub iso: Option<u32>,
    pub aperture: Option<Rational>,
    pub exposure_time: Option<Rational>,
    pub metering_mode: Option<u16>,
    pub exposure_program: Option<u16>,
    pub flash: Option<u16>,
    pub white_balance: Option<u16>,
    pub exposure_mode: Option<u16>,
    pub exposure_bias: Option<SignedRational>,
    pub color_space: Option<String>,
    pub color_profile: Option<String>,
}

impl PhotoMeta {
    /// Read the tags from the raw EXIF and ICC chunks a decoder hands out.
    pub fn from_chunks(exif: Option<&[u8]>, icc: Option<&[u8]>) -> Self {
        let mut photo = Self::default();
        if let Some(icc) = icc {
            photo.read_icc(icc);
        }
        if let Some(exif) = exif {
            photo.read_exif(exif);
        }
        photo
    }

    fn read_exif(&mut self, chunk: &[u8]) {
        let Some(tiff) = Tiff::parse(chunk) else {
            return;
        };
        let Some(ifd0) = tiff.entries(tiff.ifd0) else {
            return;
        };
        let mut exif_ifd = None;
        for entry in &ifd0 {
            match entry.tag {
                0x010F => self.make = tiff.ascii(entry),
                0x0110 => self.model = tiff.ascii(entry),
                0x8769 => exif_ifd = tiff.first_long(entry).map(|offset| offset as usize),
                _ => {}
            }
        }
        let Some(entries) = exif_ifd.and_then(|offset| tiff.entries(offset)) else {
            return;
        };
        for entry in &entries {
            match entry.tag {
                0x9003 => self.date_taken = tiff.ascii(entry),
                0x829A => self.exposure_time = tiff.rational(entry).or(self.exposure_time),
                0x829D => self.aperture = tiff.rational(entry).or(self.aperture),
                0x8827 => self.iso = tiff.first_short(entry).map(u32::from).or(self.iso),
                0x8833 => self.iso = tiff.first_long(entry).or(self.iso),
                0x8822 => self.exposure_program = tiff.first_short(entry).or(self.exposure_program),
                0x9207 => self.metering_mode = tiff.first_short(entry).or(self.metering_mode),
                0x9209 => self.flash = tiff.first_short(entry).or(self.flash),
                0x920A => self.focal_length = tiff.rational(entry).or(self.focal_length),
                0x9204 => self.exposure_bias = tiff.signed_rational(entry).or(self.exposure_bias),
                0xA402 => self.exposure_mode = tiff.first_short(entry).or(self.exposure_mode),
                0xA403 => self.white_balance = tiff.first_short(entry).or(self.white_balance),
                0xA405 => {
                    self.focal_length_35mm = tiff
                        .first_short(entry)
                        .map(u32::from)
                        .or(self.focal_length_35mm)
                }
                0xA434 => self.lens = tiff.ascii(entry),
                _ => {}
            }
        }
    }

    fn read_icc(&mut self, profile: &[u8]) {
        let Some(space) = profile.get(16..20) else {
            return;
        };
        self.color_space = std::str::from_utf8(space)
            .ok()
            .map(str::trim)
            .filter(|space| !space.is_empty())
            .map(str::to_string);

        let Some(tag_count) = be_u32(profile, 128) else {
            return;
        };
        for index in 0..tag_count.min(256) {
            let entry = 132 + index as usize * 12;
            if !matches!(profile.get(entry..entry + 4), Some(b"desc")) {
                continue;
            }
            let (Some(offset), Some(size)) =
                (be_u32(profile, entry + 4), be_u32(profile, entry + 8))
            else {
                return;
            };
            let (offset, size) = (offset as usize, size as usize);
            let end = offset.saturating_add(size).min(profile.len());
            let Some(tag) = profile.get(offset..end) else {
                return;
            };
            self.color_profile = icc_description(tag);
            return;
        }
    }
}

fn icc_description(tag: &[u8]) -> Option<String> {
    match tag.get(..4)? {
        b"desc" => {
            let len = be_u32(tag, 8)? as usize;
            let text = tag.get(12..12usize.checked_add(len)?)?;
            let text = text.split(|byte| *byte == 0).next().unwrap_or(text);
            clean_text(&String::from_utf8_lossy(text))
        }
        b"mluc" => {
            if be_u32(tag, 8)? == 0 {
                return None;
            }
            let len = be_u32(tag, 20)? as usize;
            let offset = be_u32(tag, 24)? as usize;
            let text = tag.get(offset..offset.checked_add(len)?)?;
            let units: Vec<u16> = text
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_be_bytes(*pair))
                .collect();
            clean_text(&String::from_utf16_lossy(&units))
        }
        _ => None,
    }
}

fn clean_text(text: &str) -> Option<String> {
    let text = text.trim().trim_matches('\0').trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn be_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

/// Extract `DateTimeOriginal` (0x9003) from a raw EXIF/TIFF chunk as a naive
/// camera-local wall-clock timestamp: seconds since 1970-01-01 on the camera's
/// clock, ignoring any time zone (EXIF dates carry none).
///
/// Used by "Date Taken" folder sorting. Files without a usable EXIF date fall
/// back to their modification time converted to the system's local wall clock
/// ([`local_wall_seconds`]), so both sources of the sort key share one scale
/// and a mixed folder does not shift by the time-zone offset. Returns `None`
/// when the chunk has no usable date.
pub(crate) fn capture_time_from_exif(chunk: &[u8]) -> Option<i64> {
    let tiff = Tiff::parse(chunk)?;
    let ifd0 = tiff.entries(tiff.ifd0)?;
    let exif_ifd = ifd0
        .iter()
        .find(|entry| entry.tag == 0x8769)
        .and_then(|entry| tiff.first_long(entry))? as usize;
    let entries = tiff.entries(exif_ifd)?;
    let entry = entries.iter().find(|entry| entry.tag == 0x9003)?;
    let text = tiff.ascii(entry)?;
    parse_exif_datetime(&text)
}

/// Parse an EXIF timestamp (`YYYY:MM:DD HH:MM:SS`, with `-`/`/` or `T`
/// accepted for cameras that vary the separators) into wall-clock seconds on
/// the same naive scale as [`capture_time_from_exif`].
fn parse_exif_datetime(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let mut value = 0i64;
        for &byte in &bytes[range] {
            if !byte.is_ascii_digit() {
                return None;
            }
            value = value * 10 + i64::from(byte - b'0');
        }
        Some(value)
    };
    if !matches!(bytes[4], b':' | b'-' | b'/') || !matches!(bytes[7], b':' | b'-' | b'/') {
        return None;
    }
    if !matches!(bytes[10], b' ' | b'T') || bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let year = number(0..4)?;
    let month = number(5..7)?;
    let day = number(8..10)?;
    let hour = number(11..13)?;
    let minute = number(14..16)?;
    let second = number(17..19)?;
    if year < 1
        || !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// File time on the local wall-clock scale used by
/// [`capture_time_from_exif`].
///
/// A file without an EXIF date falls back to its modification time, which is
/// a real UTC instant. Fold it into the system's local civil time so EXIF
/// dates and mtime fallbacks compare on one scale. When the platform cannot
/// resolve local time, the UTC timestamp is used unchanged.
pub(crate) fn local_wall_seconds(time: std::time::SystemTime) -> i64 {
    let unix = match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => duration.as_secs().min(i64::MAX as u64) as i64,
        Err(error) => -(error.duration().as_secs().min(i64::MAX as u64) as i64),
    };
    let Some((year, month, day, hour, minute, second)) =
        crate::platform::current().local_civil_from_unix(unix)
    else {
        return unix;
    };
    days_from_civil(i64::from(year), i64::from(month), i64::from(day)) * 86_400
        + i64::from(hour) * 3_600
        + i64::from(minute) * 60
        + i64::from(second)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = (month + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

struct Tiff<'a> {
    data: &'a [u8],
    little_endian: bool,
    ifd0: usize,
}

struct Entry {
    tag: u16,
    kind: u16,
    count: u32,
    value: usize,
}

impl<'a> Tiff<'a> {
    fn parse(chunk: &'a [u8]) -> Option<Self> {
        let data = chunk.strip_prefix(b"Exif\0\0").unwrap_or(chunk);
        let little_endian = match data.get(..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let tiff = Self {
            data,
            little_endian,
            ifd0: 0,
        };
        if tiff.u16(2)? != 42 {
            return None;
        }
        let ifd0 = tiff.u32(4)? as usize;
        Some(Self { ifd0, ..tiff })
    }

    fn bytes(&self, offset: usize, len: usize) -> Option<&'a [u8]> {
        self.data.get(offset..offset.checked_add(len)?)
    }

    fn u16(&self, offset: usize) -> Option<u16> {
        let bytes: [u8; 2] = self.bytes(offset, 2)?.try_into().ok()?;
        Some(if self.little_endian {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    }

    fn u32(&self, offset: usize) -> Option<u32> {
        let bytes: [u8; 4] = self.bytes(offset, 4)?.try_into().ok()?;
        Some(if self.little_endian {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    }

    fn i32(&self, offset: usize) -> Option<i32> {
        let bytes: [u8; 4] = self.bytes(offset, 4)?.try_into().ok()?;
        Some(if self.little_endian {
            i32::from_le_bytes(bytes)
        } else {
            i32::from_be_bytes(bytes)
        })
    }

    fn entries(&self, ifd: usize) -> Option<Vec<Entry>> {
        let count = self.u16(ifd)? as usize;
        if count > 1024 {
            return None;
        }
        let mut entries = Vec::with_capacity(count);
        for index in 0..count {
            let at = ifd.checked_add(2 + index.checked_mul(12)?)?;
            entries.push(Entry {
                tag: self.u16(at)?,
                kind: self.u16(at + 2)?,
                count: self.u32(at + 4)?,
                value: at + 8,
            });
        }
        Some(entries)
    }

    fn ascii(&self, entry: &Entry) -> Option<String> {
        if entry.kind != 2 || entry.count == 0 {
            return None;
        }
        let len = entry.count as usize;
        let start = if len <= 4 {
            entry.value
        } else {
            self.u32(entry.value)? as usize
        };
        let bytes = self.bytes(start, len)?;
        let bytes = bytes.split(|byte| *byte == 0).next().unwrap_or(bytes);
        clean_text(&String::from_utf8_lossy(bytes))
    }

    fn first_short(&self, entry: &Entry) -> Option<u16> {
        if entry.kind != 3 || entry.count == 0 {
            return None;
        }
        let start = if entry.count as usize * 2 <= 4 {
            entry.value
        } else {
            self.u32(entry.value)? as usize
        };
        self.u16(start)
    }

    fn first_long(&self, entry: &Entry) -> Option<u32> {
        if entry.kind != 4 || entry.count == 0 {
            return None;
        }
        let start = if entry.count == 1 {
            entry.value
        } else {
            self.u32(entry.value)? as usize
        };
        self.u32(start)
    }

    fn rational(&self, entry: &Entry) -> Option<Rational> {
        if entry.kind != 5 || entry.count == 0 {
            return None;
        }
        let start = self.u32(entry.value)? as usize;
        let numerator = self.u32(start)?;
        let denominator = self.u32(start.checked_add(4)?)?;
        (denominator != 0).then_some(Rational {
            numerator,
            denominator,
        })
    }

    fn signed_rational(&self, entry: &Entry) -> Option<SignedRational> {
        if entry.kind != 10 || entry.count == 0 {
            return None;
        }
        let start = self.u32(entry.value)? as usize;
        let numerator = self.i32(start)?;
        let denominator = self.i32(start.checked_add(4)?)?;
        (denominator != 0).then_some(SignedRational {
            numerator,
            denominator,
        })
    }
}

/// Match a raw EXIF TIFF payload (`Exif\0\0` already stripped) to pixels that
/// were re-encoded for export: upright, possibly rotated, cropped or scaled.
///
/// The caller resets the Orientation tag; this handles the rest of what the
/// edit invalidates:
///
/// - drops IFD1 by zeroing IFD0's next-IFD pointer. IFD1 holds a thumbnail of
///   the unedited source, which would otherwise keep showing (or leaking)
///   cropped-away content. When IFD1 and that thumbnail sit at the tail after
///   every byte the live IFD0/Exif/GPS/Interop data references, the payload is
///   truncated to that live end so the stale thumbnail bytes are gone too; a
///   layout that cannot be trimmed safely keeps them detached but present;
/// - rewrites `PixelXDimension` / `PixelYDimension` in the Exif IFD to the
///   exported size when present (SHORT or LONG, count 1).
///
/// Offsets are verified before every write; malformed payloads are left as-is.
pub(crate) fn rewrite_export_exif(payload: &mut Vec<u8>, width: u32, height: u32) {
    if !(payload.starts_with(b"II*\0") || payload.starts_with(b"MM\0*")) {
        return;
    }
    let (patches, trim_to) = {
        let Some(tiff) = Tiff::parse(payload) else {
            return;
        };
        let Some(ifd0) = tiff.entries(tiff.ifd0) else {
            return;
        };
        let mut patches: Vec<(usize, Vec<u8>)> = Vec::new();
        // The next-IFD pointer sits right after IFD0's entry list.
        let mut has_ifd1 = false;
        if let Some(count) = tiff.u16(tiff.ifd0) {
            let next = tiff
                .ifd0
                .checked_add(2)
                .and_then(|start| start.checked_add(usize::from(count).checked_mul(12)?));
            if let Some(next) = next
                && next.checked_add(4).is_some_and(|end| end <= payload.len())
            {
                has_ifd1 = tiff.u32(next).is_some_and(|offset| offset != 0);
                patches.push((next, vec![0; 4]));
            }
        }
        let exif_ifd = ifd0
            .iter()
            .find(|entry| entry.tag == 0x8769)
            .and_then(|entry| tiff.first_long(entry).map(|offset| offset as usize));
        if let Some(entries) = exif_ifd.and_then(|ifd| tiff.entries(ifd)) {
            let little_endian = tiff.little_endian;
            for entry in &entries {
                let value = match entry.tag {
                    0xA002 => width,
                    0xA003 => height,
                    _ => continue,
                };
                if entry.count != 1 {
                    continue;
                }
                let encoded = match entry.kind {
                    3 if value <= u32::from(u16::MAX) => {
                        let short = value as u16;
                        if little_endian {
                            short.to_le_bytes().to_vec()
                        } else {
                            short.to_be_bytes().to_vec()
                        }
                    }
                    4 => {
                        if little_endian {
                            value.to_le_bytes().to_vec()
                        } else {
                            value.to_be_bytes().to_vec()
                        }
                    }
                    _ => continue,
                };
                if entry
                    .value
                    .checked_add(encoded.len())
                    .is_some_and(|end| end <= payload.len())
                {
                    patches.push((entry.value, encoded));
                }
            }
        }
        let trim_to = trim_export_exif_tail(payload, &tiff, &ifd0);
        if has_ifd1 && trim_to.is_none() {
            crate::log_debug!(
                "EXIF thumbnail bytes could not be trimmed safely; leaving them detached"
            );
        }
        (patches, trim_to)
    };
    for (at, bytes) in patches {
        payload[at..at + bytes.len()].copy_from_slice(&bytes);
    }
    if let Some(len) = trim_to {
        payload.truncate(len);
    }
}

/// Byte size of one TIFF value of type `kind`, for the types EXIF writers use.
/// `None` makes the tail trim give up instead of guessing offsets.
fn tiff_value_size(kind: u16) -> Option<usize> {
    Some(match kind {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    })
}

/// Tags whose payload is stored out of line but is not a metadata IFD this
/// walk follows. Image-data pointers would need their own range accounting, so
/// their presence simply keeps the payload from being trimmed.
const UNSUPPORTED_OFFSET_TAGS: [u16; 9] = [
    0x0111, // StripOffsets
    0x0117, // StripByteCounts
    0x0120, // FreeOffsets
    0x0121, // FreeByteCounts
    0x0144, // TileOffsets
    0x0145, // TileByteCounts
    0x014A, // SubIFDs
    0x0201, // JPEGInterchangeFormat (belongs in IFD1, not the live IFDs)
    0x0202, // JPEGInterchangeFormatLength
];

fn entry_integer(tiff: &Tiff<'_>, entry: &Entry) -> Option<u32> {
    if entry.count != 1 {
        return None;
    }
    match entry.kind {
        3 => tiff.first_short(entry).map(u32::from),
        4 => tiff.first_long(entry),
        _ => None,
    }
}

/// If IFD1 and its JPEG thumbnail occupy the tail after every byte the live
/// IFDs (IFD0, Exif, GPS, Interop) reference, return the payload length that
/// keeps all live data and drops the stale thumbnail; otherwise `None`.
fn trim_export_exif_tail(payload: &[u8], tiff: &Tiff<'_>, ifd0: &[Entry]) -> Option<usize> {
    let next_at = tiff
        .ifd0
        .checked_add(2)?
        .checked_add(ifd0.len().checked_mul(12)?)?;
    let ifd1 = tiff.u32(next_at)? as usize;
    if ifd1 == 0 {
        return None;
    }

    // Walk the live metadata IFDs and record the end of the last byte they
    // reference: their tables, out-of-line values, and nested Exif/GPS/Interop
    // pointers. IFD0's next-IFD link (IFD1) is deliberately not followed.
    let mut live_end = 8usize;
    let mut pending = vec![(tiff.ifd0, true)];
    let mut visited = Vec::new();
    while let Some((offset, root)) = pending.pop() {
        if visited.contains(&offset) {
            return None;
        }
        visited.push(offset);
        let entries = tiff.entries(offset)?;
        let table_end = offset
            .checked_add(2)?
            .checked_add(entries.len().checked_mul(12)?)?
            .checked_add(4)?;
        if table_end > payload.len() || (!root && tiff.u32(table_end - 4)? != 0) {
            return None;
        }
        live_end = live_end.max(table_end);
        for entry in &entries {
            if UNSUPPORTED_OFFSET_TAGS.contains(&entry.tag) {
                return None;
            }
            match entry.tag {
                0x8769 | 0x8825 | 0xA005 => {
                    if entry.kind != 4 || entry.count != 1 {
                        return None;
                    }
                    pending.push((tiff.first_long(entry)? as usize, false));
                    continue;
                }
                _ => {}
            }
            let size = usize::try_from(entry.count)
                .ok()?
                .checked_mul(tiff_value_size(entry.kind)?)?;
            if size <= 4 {
                continue;
            }
            let end = (tiff.u32(entry.value)? as usize).checked_add(size)?;
            if end > payload.len() {
                return None;
            }
            live_end = live_end.max(end);
        }
    }

    // IFD1 and its thumbnail must both lie past every live byte; a writer that
    // interleaves them with live values would need offsets relocated.
    if ifd1 < live_end {
        return None;
    }
    let entries = tiff.entries(ifd1)?;
    let table_end = ifd1
        .checked_add(2)?
        .checked_add(entries.len().checked_mul(12)?)?
        .checked_add(4)?;
    if table_end > payload.len() || tiff.u32(table_end - 4)? != 0 {
        return None;
    }
    let mut thumb_start = None;
    let mut thumb_len = None;
    for entry in &entries {
        match entry.tag {
            0x0201 => thumb_start = Some(entry_integer(tiff, entry)? as usize),
            0x0202 => thumb_len = Some(entry_integer(tiff, entry)? as usize),
            _ => {}
        }
    }
    if let Some(start) = thumb_start {
        if start < live_end {
            return None;
        }
        if let Some(length) = thumb_len
            && start.checked_add(length)? > payload.len()
        {
            return None;
        }
    } else if thumb_len.is_some() {
        return None;
    }
    (live_end < payload.len()).then_some(live_end)
}

/// Rebuild an export EXIF payload for sharing: only non-identifying technical
/// fields survive and the payload is written from scratch as a new
/// little-endian TIFF.
///
/// Kept: Orientation (always 1, because the exported pixels are upright), the
/// exposure/capture settings the property panel shows (exposure time, f-number,
/// program, ISO, exposure bias, metering, flash, focal length, 35 mm equivalent,
/// exposure mode, white balance), ColorSpace and the exported pixel dimensions.
/// Dropped with every other source byte: GPS, make/model/lens identity, serial
/// numbers and owner names, all timestamps, software/artist/copyright/comment
/// text, maker notes, the IFD1 thumbnail and vendor extensions. Rebuilding
/// instead of patching guarantees nothing unreferenced survives.
///
/// Returns `None` when the source is not a parsable TIFF; callers must omit
/// EXIF then rather than fall back to the unsanitized payload.
pub(crate) fn sanitize_export_exif(payload: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let tiff = Tiff::parse(payload)?;
    let ifd0 = tiff.entries(tiff.ifd0)?;
    let exif_ifd = ifd0
        .iter()
        .find(|entry| entry.tag == 0x8769)
        .and_then(|entry| tiff.first_long(entry))
        .and_then(|offset| tiff.entries(offset as usize));
    let mut entries: Vec<(u16, SanitizedValue)> = Vec::new();
    if let Some(source) = exif_ifd {
        for entry in &source {
            if let Some(value) = safe_exif_value(&tiff, entry) {
                entries.push((entry.tag, value));
            }
        }
    }
    entries.retain(|(tag, _)| *tag != 0xA002 && *tag != 0xA003);
    entries.push((0xA002, SanitizedValue::Long(width)));
    entries.push((0xA003, SanitizedValue::Long(height)));
    entries.sort_by_key(|(tag, _)| *tag);
    Some(encode_minimal_exif(&entries))
}

#[derive(Clone, Copy)]
enum SanitizedValue {
    Short(u16),
    Long(u32),
    Rational(u32, u32),
    SRational(i32, i32),
}

/// Whitelist of Exif-IFD tags that describe how the picture was taken without
/// identifying the photographer, the device or the moment.
fn safe_exif_value(tiff: &Tiff<'_>, entry: &Entry) -> Option<SanitizedValue> {
    match entry.tag {
        0x829A | 0x829D | 0x920A => tiff
            .rational(entry)
            .map(|value| SanitizedValue::Rational(value.numerator, value.denominator)),
        0x8822 | 0x8827 | 0x9207 | 0x9209 | 0xA001 | 0xA402 | 0xA403 | 0xA405 => {
            tiff.first_short(entry).map(SanitizedValue::Short)
        }
        0x9204 => tiff
            .signed_rational(entry)
            .map(|value| SanitizedValue::SRational(value.numerator, value.denominator)),
        0x8833 => tiff.first_long(entry).map(SanitizedValue::Long),
        _ => None,
    }
}

fn push_tiff_entry(out: &mut Vec<u8>, tag: u16, kind: u16, count: u32, value: [u8; 4]) {
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&value);
}

/// A SHORT stored inline in the 4-byte value field of a little-endian entry.
fn short_value(value: u16) -> [u8; 4] {
    let bytes = value.to_le_bytes();
    [bytes[0], bytes[1], 0, 0]
}

/// Write a fresh TIFF whose IFD0 holds Orientation=1 and an Exif IFD pointer,
/// and whose Exif IFD holds `entries` (sorted by tag) with out-of-line
/// rationals appended after both tables.
fn encode_minimal_exif(entries: &[(u16, SanitizedValue)]) -> Vec<u8> {
    const IFD0_OFFSET: usize = 8;
    // IFD0: count(2) + two 12-byte entries + next-IFD pointer(4).
    const EXIF_IFD_OFFSET: u32 = (IFD0_OFFSET + 2 + 2 * 12 + 4) as u32; // 38
    let data_start = EXIF_IFD_OFFSET as usize + 2 + entries.len() * 12 + 4;
    let mut out = Vec::with_capacity(data_start);
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&(IFD0_OFFSET as u32).to_le_bytes());
    // IFD0: Orientation (reset for upright pixels) + Exif IFD pointer.
    out.extend_from_slice(&2u16.to_le_bytes());
    push_tiff_entry(&mut out, 0x0112, 3, 1, short_value(1));
    push_tiff_entry(&mut out, 0x8769, 4, 1, EXIF_IFD_OFFSET.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    // Exif IFD.
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    let mut extra = Vec::new();
    for (tag, value) in entries {
        let (kind, encoded) = match *value {
            SanitizedValue::Short(short) => (3, short_value(short)),
            SanitizedValue::Long(long) => (4, long.to_le_bytes()),
            SanitizedValue::Rational(numerator, denominator) => {
                let offset = (data_start + extra.len()) as u32;
                extra.extend_from_slice(&numerator.to_le_bytes());
                extra.extend_from_slice(&denominator.to_le_bytes());
                (5, offset.to_le_bytes())
            }
            SanitizedValue::SRational(numerator, denominator) => {
                let offset = (data_start + extra.len()) as u32;
                extra.extend_from_slice(&numerator.to_le_bytes());
                extra.extend_from_slice(&denominator.to_le_bytes());
                (10, offset.to_le_bytes())
            }
        };
        push_tiff_entry(&mut out, *tag, kind, 1, encoded);
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    debug_assert_eq!(out.len(), data_start);
    out.extend_from_slice(&extra);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_u16(data: &mut Vec<u8>, value: u16) {
        data.extend_from_slice(&value.to_le_bytes());
    }

    fn push_u32(data: &mut Vec<u8>, value: u32) {
        data.extend_from_slice(&value.to_le_bytes());
    }

    fn push_entry(data: &mut Vec<u8>, tag: u16, kind: u16, count: u32, value: u32) {
        push_u16(data, tag);
        push_u16(data, kind);
        push_u32(data, count);
        push_u32(data, value);
    }

    fn push_rational_entry(data: &mut Vec<u8>, tag: u16, kind: u16, offset: u32) {
        push_entry(data, tag, kind, 1, offset);
    }

    /// Little-endian TIFF with an IFD0 (make, model, Exif pointer) and an Exif
    /// IFD carrying the fields the dialog shows.
    fn exif_fixture() -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(b"Exif\0\0");
        data.extend_from_slice(b"II");
        push_u16(&mut data, 42);
        push_u32(&mut data, 8);

        // IFD0 at 8: 3 entries + next pointer, then the strings at 50.
        push_u16(&mut data, 3);
        push_entry(&mut data, 0x010F, 2, 5, 50); // Make -> "Fuji"
        push_entry(&mut data, 0x0110, 2, 5, 55); // Model -> "X-T5"
        push_entry(&mut data, 0x8769, 4, 1, 60); // Exif IFD
        push_u32(&mut data, 0);
        data.extend_from_slice(b"Fuji\0");
        data.extend_from_slice(b"X-T5\0");

        // Exif IFD at 60: 12 entries + next pointer, then the values at 210.
        push_u16(&mut data, 12);
        push_entry(&mut data, 0x9003, 2, 20, 242); // DateTimeOriginal
        push_rational_entry(&mut data, 0x829A, 5, 210); // ExposureTime 1/500
        push_rational_entry(&mut data, 0x829D, 5, 218); // FNumber 28/10
        push_entry(&mut data, 0x8827, 3, 1, 500); // ISO
        push_entry(&mut data, 0x8822, 3, 1, 3); // ExposureProgram
        push_entry(&mut data, 0x9207, 3, 1, 5); // MeteringMode
        push_entry(&mut data, 0x9209, 3, 1, 0); // Flash
        push_rational_entry(&mut data, 0x920A, 5, 226); // FocalLength
        push_rational_entry(&mut data, 0x9204, 10, 234); // ExposureBias
        push_entry(&mut data, 0xA402, 3, 1, 0); // ExposureMode
        push_entry(&mut data, 0xA403, 3, 1, 0); // WhiteBalance
        push_entry(&mut data, 0xA405, 3, 1, 27); // FocalLength35mm
        push_u32(&mut data, 0);

        for (numerator, denominator) in [(1, 500), (28, 10), (18, 1), (0, 100)] {
            push_u32(&mut data, numerator);
            push_u32(&mut data, denominator);
        }
        data.extend_from_slice(b"2023:07:01 16:18:17\0");
        data
    }

    #[test]
    fn reads_the_exif_tags_the_dialog_shows() {
        let photo = PhotoMeta::from_chunks(Some(&exif_fixture()), None);
        assert_eq!(photo.make.as_deref(), Some("Fuji"));
        assert_eq!(photo.model.as_deref(), Some("X-T5"));
        assert_eq!(photo.date_taken.as_deref(), Some("2023:07:01 16:18:17"));
        assert_eq!(photo.iso, Some(500));
        assert_eq!(photo.exposure_program, Some(3));
        assert_eq!(photo.metering_mode, Some(5));
        assert_eq!(photo.flash, Some(0));
        assert_eq!(photo.exposure_mode, Some(0));
        assert_eq!(photo.white_balance, Some(0));
        assert_eq!(photo.focal_length_35mm, Some(27));
        assert_eq!(photo.exposure_time.map(Rational::value), Some(1.0 / 500.0));
        assert_eq!(photo.aperture.map(Rational::value), Some(2.8));
        assert_eq!(photo.focal_length.map(Rational::value), Some(18.0));
        assert_eq!(photo.exposure_bias.map(SignedRational::value), Some(0.0));
    }

    #[test]
    fn capture_time_reads_date_time_original() {
        // 2023-07-01 16:18:17 treated as UTC.
        assert_eq!(capture_time_from_exif(&exif_fixture()), Some(1_688_228_297));
        assert_eq!(parse_exif_datetime("1970:01:01 00:00:00"), Some(0));
        assert_eq!(
            parse_exif_datetime("2000:01:01 00:00:00"),
            Some(946_684_800)
        );
        assert_eq!(
            parse_exif_datetime("2024:02:29 12:00:00"),
            Some(1_709_208_000)
        );
        assert_eq!(
            parse_exif_datetime("2023-07-01T16:18:17"),
            Some(1_688_228_297)
        );
    }

    #[test]
    fn capture_time_rejects_missing_or_invalid_dates() {
        assert_eq!(parse_exif_datetime("0000:00:00 00:00:00"), None);
        assert_eq!(parse_exif_datetime("2023:02:30 00:00:00"), None);
        assert_eq!(parse_exif_datetime("2023:13:01 00:00:00"), None);
        assert_eq!(parse_exif_datetime("2023:07:01 24:00:00"), None);
        assert_eq!(parse_exif_datetime("2023:07:01 16:60:00"), None);
        assert_eq!(parse_exif_datetime("short"), None);
        assert_eq!(capture_time_from_exif(b"not exif"), None);
        let mut without_date = exif_fixture();
        // Blanking the DateTimeOriginal tag id leaves only other Exif entries.
        let entry = without_date
            .windows(2)
            .position(|window| window == [0x03, 0x90])
            .unwrap();
        without_date[entry] = 0;
        without_date[entry + 1] = 0;
        assert_eq!(capture_time_from_exif(&without_date), None);
    }

    #[test]
    fn exif_wall_time_matches_the_local_fallback_of_the_same_instant() {
        use std::time::{Duration, UNIX_EPOCH};
        let instant = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let Some((year, month, day, hour, minute, second)) =
            crate::platform::current().local_civil_from_unix(1_700_000_000)
        else {
            // A platform without local-time support falls back to UTC for both
            // sources, which is consistent by itself.
            assert_eq!(local_wall_seconds(instant), 1_700_000_000);
            return;
        };
        let text = format!("{year:04}:{month:02}:{day:02} {hour:02}:{minute:02}:{second:02}");
        assert_eq!(
            parse_exif_datetime(&text),
            Some(local_wall_seconds(instant)),
            "EXIF local wall clock and the mtime fallback must share one scale"
        );
    }

    fn icc_fixture(kind: &[u8], description: &str) -> Vec<u8> {
        let mut tag = Vec::new();
        tag.extend_from_slice(kind);
        tag.extend_from_slice(&[0; 4]);
        if kind == b"desc" {
            tag.extend_from_slice(&((description.len() as u32 + 1).to_be_bytes()));
            tag.extend_from_slice(description.as_bytes());
            tag.push(0);
        } else {
            tag.extend_from_slice(&1u32.to_be_bytes());
            tag.extend_from_slice(&12u32.to_be_bytes());
            tag.extend_from_slice(b"enUS");
            tag.extend_from_slice(&((description.len() as u32) * 2).to_be_bytes());
            tag.extend_from_slice(&28u32.to_be_bytes());
            for unit in description.encode_utf16() {
                tag.extend_from_slice(&unit.to_be_bytes());
            }
        }

        let tag_offset = 144u32;
        let mut profile = vec![0u8; 132];
        profile[16..20].copy_from_slice(b"RGB ");
        profile[128..132].copy_from_slice(&1u32.to_be_bytes());
        profile.extend_from_slice(b"desc");
        profile.extend_from_slice(&tag_offset.to_be_bytes());
        profile.extend_from_slice(&(tag.len() as u32).to_be_bytes());
        profile.extend_from_slice(&tag);
        profile
    }

    #[test]
    fn reads_icc_color_space_and_v2_description() {
        let profile = icc_fixture(b"desc", "sRGB IEC61966-2.1");
        let photo = PhotoMeta::from_chunks(None, Some(&profile));
        assert_eq!(photo.color_space.as_deref(), Some("RGB"));
        assert_eq!(photo.color_profile.as_deref(), Some("sRGB IEC61966-2.1"));
    }

    #[test]
    fn reads_icc_v4_multilingual_description() {
        let profile = icc_fixture(b"mluc", "Display P3");
        let photo = PhotoMeta::from_chunks(None, Some(&profile));
        assert_eq!(photo.color_profile.as_deref(), Some("Display P3"));
    }

    #[test]
    fn truncated_exif_is_ignored() {
        let fixture = exif_fixture();
        for len in [0, 3, 7, 20, 60] {
            let photo = PhotoMeta::from_chunks(Some(&fixture[..len]), None);
            assert_eq!(photo, PhotoMeta::default());
        }
    }

    #[test]
    fn export_rewrite_handles_big_endian_and_trims_the_tail_thumbnail() {
        let mut data = Vec::new();
        data.extend_from_slice(b"MM");
        data.extend_from_slice(&42u16.to_be_bytes());
        data.extend_from_slice(&8u32.to_be_bytes());
        // IFD0 at 8: Exif IFD pointer + next IFD (IFD1) pointer.
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&0x8769u16.to_be_bytes());
        data.extend_from_slice(&4u16.to_be_bytes());
        data.extend_from_slice(&1u32.to_be_bytes());
        data.extend_from_slice(&26u32.to_be_bytes());
        data.extend_from_slice(&56u32.to_be_bytes());
        // Exif IFD at 26: PixelXDimension as SHORT, PixelYDimension as LONG.
        data.extend_from_slice(&2u16.to_be_bytes());
        data.extend_from_slice(&0xA002u16.to_be_bytes());
        data.extend_from_slice(&3u16.to_be_bytes());
        data.extend_from_slice(&1u32.to_be_bytes());
        data.extend_from_slice(&8u16.to_be_bytes());
        data.extend_from_slice(&[0, 0]);
        data.extend_from_slice(&0xA003u16.to_be_bytes());
        data.extend_from_slice(&4u16.to_be_bytes());
        data.extend_from_slice(&1u32.to_be_bytes());
        data.extend_from_slice(&6u32.to_be_bytes());
        data.extend_from_slice(&0u32.to_be_bytes());
        // IFD1 at 56: thumbnail at 86 (4 bytes) after the directory.
        data.extend_from_slice(&2u16.to_be_bytes());
        data.extend_from_slice(&0x0201u16.to_be_bytes());
        data.extend_from_slice(&4u16.to_be_bytes());
        data.extend_from_slice(&1u32.to_be_bytes());
        data.extend_from_slice(&86u32.to_be_bytes());
        data.extend_from_slice(&0x0202u16.to_be_bytes());
        data.extend_from_slice(&4u16.to_be_bytes());
        data.extend_from_slice(&1u32.to_be_bytes());
        data.extend_from_slice(&4u32.to_be_bytes());
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(data.len(), 90);

        rewrite_export_exif(&mut data, 4, 3);

        assert_eq!(&data[22..26], &[0, 0, 0, 0], "IFD0 next pointer cleared");
        assert_eq!(
            u16::from_be_bytes(data[36..38].try_into().unwrap()),
            4,
            "PixelXDimension (SHORT) follows the export"
        );
        assert_eq!(
            u32::from_be_bytes(data[48..52].try_into().unwrap()),
            3,
            "PixelYDimension (LONG) follows the export"
        );
        assert_eq!(
            data.len(),
            56,
            "IFD1 and its trailing thumbnail are trimmed off"
        );
        assert!(
            !data.windows(4).any(|window| window == b"\xDE\xAD\xBE\xEF"),
            "the thumbnail bytes must not survive"
        );
    }

    #[test]
    fn export_rewrite_trims_a_little_endian_tail_thumbnail_and_keeps_live_tags() {
        let mut data = Vec::new();
        data.extend_from_slice(b"II");
        push_u16(&mut data, 42);
        push_u32(&mut data, 8);
        // IFD0 at 8: Make (value at 38) + Exif IFD pointer (44); next = IFD1 (62).
        push_u16(&mut data, 2);
        push_entry(&mut data, 0x010F, 2, 5, 38); // Make -> "Test\0"
        push_entry(&mut data, 0x8769, 4, 1, 44);
        push_u32(&mut data, 62);
        data.extend_from_slice(b"Test\0"); // 38..43
        data.push(0); // keeps the Exif IFD on an even offset
        // Exif IFD at 44: PixelXDimension (SHORT, inline) + next pointer.
        push_u16(&mut data, 1);
        push_entry(&mut data, 0xA002, 3, 1, 8);
        push_u32(&mut data, 0);
        // IFD1 at 62: thumbnail at 92, length 4; then the fake JPEG bytes.
        push_u16(&mut data, 2);
        push_entry(&mut data, 0x0201, 4, 1, 92);
        push_entry(&mut data, 0x0202, 4, 1, 4);
        push_u32(&mut data, 0);
        data.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xD9]);
        assert_eq!(data.len(), 96);

        rewrite_export_exif(&mut data, 4, 3);

        assert_eq!(data.len(), 62, "the live IFDs end before IFD1");
        assert_eq!(&data[34..38], &[0, 0, 0, 0], "IFD0 next pointer cleared");
        assert_eq!(
            u16::from_le_bytes(data[54..56].try_into().unwrap()),
            4,
            "PixelXDimension follows the export"
        );
        assert!(
            data.windows(5).any(|window| window == b"Test\0"),
            "live out-of-line values must survive the trim"
        );
        assert!(
            !data.windows(4).any(|window| window == b"\xFF\xD8\xFF\xD9"),
            "the thumbnail JPEG must be dropped with the trailing IFD1"
        );
    }

    #[test]
    fn export_rewrite_keeps_thumbnail_bytes_when_live_data_follows_ifd1() {
        let mut data = Vec::new();
        data.extend_from_slice(b"II");
        push_u16(&mut data, 42);
        push_u32(&mut data, 8);
        // IFD0 at 8: Make stored after IFD1 (at 60), next IFD = 38.
        push_u16(&mut data, 2);
        push_entry(&mut data, 0x010F, 2, 5, 60);
        push_entry(&mut data, 0x0112, 3, 1, 1); // Orientation, inline
        push_u32(&mut data, 38);
        // IFD1 at 38: thumbnail at 56 (4 bytes); directory ends at 56.
        push_u16(&mut data, 1);
        push_entry(&mut data, 0x0201, 4, 1, 56);
        push_u32(&mut data, 0);
        data.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xD9]); // 56..60
        data.extend_from_slice(b"Test\0"); // 60..65, live Make value
        assert_eq!(data.len(), 65);

        rewrite_export_exif(&mut data, 4, 3);

        assert_eq!(data.len(), 65, "live data after IFD1 blocks trimming");
        assert_eq!(&data[34..38], &[0, 0, 0, 0], "IFD1 is still detached");
        assert_eq!(
            &data[56..60],
            b"\xFF\xD8\xFF\xD9",
            "without a safe trim the thumbnail bytes stay in place"
        );
        assert!(data.windows(5).any(|window| window == b"Test\0"));
    }

    /// Camera-shaped EXIF with identity, timestamps, GPS, maker note and a
    /// lens model next to the technical fields the sanitizer keeps.
    ///
    /// Layout: IFD0 @ 8 (8 entries, ends 110), values 110..164, Exif IFD @ 164
    /// (18 entries, ends 386), values 386..464 (last byte a padding), GPS IFD
    /// @ 464 (ends 502).
    fn sharing_exif_fixture() -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(b"II");
        push_u16(&mut data, 42);
        push_u32(&mut data, 8);
        // IFD0.
        push_u16(&mut data, 8);
        push_entry(&mut data, 0x010F, 2, 6, 110); // Make -> "Canon"
        push_entry(&mut data, 0x0110, 2, 7, 116); // Model -> "EOS R5"
        push_entry(&mut data, 0x0112, 3, 1, 6); // Orientation
        push_entry(&mut data, 0x0131, 2, 9, 124); // Software -> "Firmware"
        push_entry(&mut data, 0x0132, 2, 20, 144); // DateTime
        push_entry(&mut data, 0x013B, 2, 9, 134); // Artist -> "Jane Doe"
        push_entry(&mut data, 0x8769, 4, 1, 164); // Exif IFD
        push_entry(&mut data, 0x8825, 4, 1, 464); // GPS IFD
        push_u32(&mut data, 0);
        data.extend_from_slice(b"Canon\0"); // 110..116
        data.extend_from_slice(b"EOS R5\0"); // 116..123
        data.push(0); // 123 -> 124
        data.extend_from_slice(b"Firmware\0"); // 124..133
        data.push(0); // 133 -> 134
        data.extend_from_slice(b"Jane Doe\0"); // 134..143
        data.push(0); // 143 -> 144
        data.extend_from_slice(b"2023:07:01 16:18:17\0"); // 144..164
        assert_eq!(data.len(), 164);

        // Exif IFD.
        push_u16(&mut data, 18);
        push_entry(&mut data, 0x829A, 5, 1, 431); // ExposureTime 1/500
        push_entry(&mut data, 0x829D, 5, 1, 439); // FNumber 28/10
        push_entry(&mut data, 0x8822, 3, 1, 3); // ExposureProgram
        push_entry(&mut data, 0x8827, 3, 1, 400); // ISO
        push_entry(&mut data, 0x9003, 2, 20, 386); // DateTimeOriginal
        push_entry(&mut data, 0x9204, 10, 1, 447); // ExposureBias -1/3
        push_entry(&mut data, 0x9207, 3, 1, 5); // MeteringMode
        push_entry(&mut data, 0x9209, 3, 1, 16); // Flash
        push_entry(&mut data, 0x920A, 5, 1, 455); // FocalLength 50/1
        push_entry(&mut data, 0x927C, 7, 10, 421); // MakerNote "SECRETMODE"
        push_entry(&mut data, 0xA001, 3, 1, 1); // ColorSpace
        push_entry(&mut data, 0xA002, 4, 1, 100); // PixelXDimension
        push_entry(&mut data, 0xA003, 4, 1, 80); // PixelYDimension
        push_entry(&mut data, 0xA402, 3, 1, 0); // ExposureMode
        push_entry(&mut data, 0xA403, 3, 1, 1); // WhiteBalance
        push_entry(&mut data, 0xA405, 3, 1, 50); // FocalLengthIn35mmFilm
        push_entry(&mut data, 0xA431, 2, 10, 406); // BodySerialNumber -> "SN1234567"
        push_entry(&mut data, 0xA434, 2, 5, 416); // LensModel -> "RF50"
        push_u32(&mut data, 0);
        assert_eq!(data.len(), 386);

        data.extend_from_slice(b"2023:07:01 16:18:17\0"); // 386..406
        data.extend_from_slice(b"SN1234567\0"); // 406..416
        data.extend_from_slice(b"RF50\0"); // 416..421
        data.extend_from_slice(b"SECRETMODE"); // 421..431
        for (numerator, denominator) in [(1u32, 500u32), (28, 10)] {
            push_u32(&mut data, numerator);
            push_u32(&mut data, denominator);
        } // 431..447
        push_u32(&mut data, (-1i32) as u32);
        push_u32(&mut data, 3); // 447..455, ExposureBias -1/3
        push_u32(&mut data, 50);
        push_u32(&mut data, 1); // 455..463, FocalLength 50/1
        data.push(0); // 463 -> 464, keep the GPS IFD on an even offset
        assert_eq!(data.len(), 464);

        // GPS IFD: LatitudeRef + one rational.
        push_u16(&mut data, 2);
        push_entry(&mut data, 0x0001, 2, 2, 0x4E); // "N\0" inline
        push_entry(&mut data, 0x0002, 5, 1, 494);
        push_u32(&mut data, 0);
        assert_eq!(data.len(), 494);
        push_u32(&mut data, 40);
        push_u32(&mut data, 1);
        assert_eq!(data.len(), 502);
        data
    }

    #[test]
    fn sanitized_export_exif_keeps_technical_tags_and_drops_identity() {
        let fixture = sharing_exif_fixture();
        let out = sanitize_export_exif(&fixture, 640, 480).expect("TIFF should sanitize");

        assert!(
            out.starts_with(b"II*\0"),
            "output is a fresh little-endian TIFF"
        );
        let tiff = Tiff::parse(&out).expect("sanitized payload must parse");
        let ifd0 = tiff.entries(tiff.ifd0).expect("IFD0");
        assert_eq!(
            ifd0.iter().map(|entry| entry.tag).collect::<Vec<_>>(),
            vec![0x0112, 0x8769],
            "IFD0 keeps only Orientation and the Exif IFD pointer"
        );
        let orientation = ifd0.iter().find(|entry| entry.tag == 0x0112).unwrap();
        assert_eq!(tiff.first_short(orientation), Some(1));

        let exif_ifd = ifd0.iter().find(|entry| entry.tag == 0x8769).unwrap();
        let exif_offset = tiff.first_long(exif_ifd).expect("Exif IFD pointer") as usize;
        let entries = tiff.entries(exif_offset).expect("Exif IFD");
        let tags: Vec<u16> = entries.iter().map(|entry| entry.tag).collect();
        assert_eq!(
            tags,
            vec![
                0x829A, 0x829D, 0x8822, 0x8827, 0x9204, 0x9207, 0x9209, 0x920A, 0xA001, 0xA002,
                0xA003, 0xA402, 0xA403, 0xA405
            ]
        );

        let photo = PhotoMeta::from_chunks(Some(&out), None);
        assert_eq!(photo.make, None);
        assert_eq!(photo.model, None);
        assert_eq!(photo.lens, None);
        assert_eq!(photo.date_taken, None);
        assert_eq!(photo.iso, Some(400));
        assert_eq!(photo.exposure_program, Some(3));
        assert_eq!(photo.metering_mode, Some(5));
        assert_eq!(photo.flash, Some(16));
        assert_eq!(photo.exposure_mode, Some(0));
        assert_eq!(photo.white_balance, Some(1));
        assert_eq!(photo.focal_length_35mm, Some(50));
        assert_eq!(photo.exposure_time.map(Rational::value), Some(1.0 / 500.0));
        assert_eq!(photo.aperture.map(Rational::value), Some(2.8));
        assert_eq!(photo.focal_length.map(Rational::value), Some(50.0));
        assert_eq!(
            photo.exposure_bias.map(SignedRational::value),
            Some(-1.0 / 3.0)
        );

        let dimension = |tag: u16| {
            let entry = entries.iter().find(|entry| entry.tag == tag).unwrap();
            (entry.kind, tiff.first_long(entry))
        };
        assert_eq!(dimension(0xA002), (4, Some(640)));
        assert_eq!(dimension(0xA003), (4, Some(480)));

        for needle in [
            b"Canon\0".as_slice(),
            b"EOS R5\0",
            b"Jane Doe\0",
            b"SECRETMODE",
            b"SN1234567\0",
            b"RF50\0",
            b"2023:07:01",
            b"Firmware\0",
        ] {
            assert!(
                !out.windows(needle.len()).any(|window| window == needle),
                "sanitized payload leaked {:?}",
                String::from_utf8_lossy(needle)
            );
        }
        assert!(out.len() < fixture.len());
    }

    #[test]
    fn sanitized_export_exif_reads_big_endian_sources() {
        let mut data = Vec::new();
        data.extend_from_slice(b"Exif\0\0");
        data.extend_from_slice(b"MM");
        data.extend_from_slice(&42u16.to_be_bytes());
        data.extend_from_slice(&8u32.to_be_bytes());
        // IFD0 at 8: Exif IFD pointer.
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&0x8769u16.to_be_bytes());
        data.extend_from_slice(&4u16.to_be_bytes());
        data.extend_from_slice(&1u32.to_be_bytes());
        data.extend_from_slice(&26u32.to_be_bytes());
        data.extend_from_slice(&0u32.to_be_bytes());
        // Exif IFD at 26: ISO + DateTimeOriginal at 56.
        data.extend_from_slice(&2u16.to_be_bytes());
        data.extend_from_slice(&0x8827u16.to_be_bytes());
        data.extend_from_slice(&3u16.to_be_bytes());
        data.extend_from_slice(&1u32.to_be_bytes());
        data.extend_from_slice(&320u16.to_be_bytes());
        data.extend_from_slice(&[0, 0]);
        data.extend_from_slice(&0x9003u16.to_be_bytes());
        data.extend_from_slice(&2u16.to_be_bytes());
        data.extend_from_slice(&20u32.to_be_bytes());
        data.extend_from_slice(&56u32.to_be_bytes());
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(b"2023:07:01 16:18:17\0");

        let out = sanitize_export_exif(&data, 10, 20).expect("big-endian TIFF");
        assert!(out.starts_with(b"II*\0"));
        let photo = PhotoMeta::from_chunks(Some(&out), None);
        assert_eq!(photo.iso, Some(320));
        assert_eq!(photo.date_taken, None);
        assert!(
            !out.windows(19)
                .any(|window| window == b"2023:07:01 16:18:17")
        );
    }

    #[test]
    fn sanitized_export_exif_drops_malformed_payloads() {
        assert!(sanitize_export_exif(b"not exif", 1, 1).is_none());
        assert!(sanitize_export_exif(b"II*\0", 1, 1).is_none());
        let mut broken = sharing_exif_fixture();
        broken[4..8].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        assert!(sanitize_export_exif(&broken, 1, 1).is_none());
    }
}
