//! Crash reports for builds that abort on panic.
//!
//! Release builds use `panic = "abort"` and strip symbols, so a panic would
//! otherwise leave nothing behind. The hook runs before the abort and writes
//! the message, location and a backtrace to `<config>/logs/crash-*.log`.
//! Normal startup only registers the hook; no file is touched until a panic.

use std::backtrace::Backtrace;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Crash reports kept in the log directory; older ones are removed.
const MAX_REPORTS: usize = 5;

/// Register the panic hook. Call once, before the UI starts.
pub fn install() {
    std::panic::set_hook(Box::new(|info| {
        let mut report = report(info);
        match write_report(&report) {
            Some(path) => {
                let _ = writeln!(report, "crash report: {}", path.display());
            }
            None => report.push_str("crash report: could not write to the log directory\n"),
        }
        // Keep the console behaviour of the default hook for debug builds and
        // for anyone running from a terminal. Use the raw handle: `eprintln!`
        // itself panics when stderr is a broken pipe. The unit test triggers a
        // deliberate panic, so it skips the console copy.
        #[cfg(not(test))]
        {
            let mut stderr = std::io::stderr().lock();
            let _ = stderr.write_all(report.as_bytes());
        }
    }));
}

/// Directory holding crash reports. `None` when the platform exposes no
/// writable config location; callers then simply skip the report.
pub fn log_dir() -> Option<PathBuf> {
    crate::settings::config_path()
        .and_then(|path| path.parent().map(|config_dir| config_dir.join("logs")))
}

fn report(info: &std::panic::PanicHookInfo<'_>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "picViewerApp {}", crate::theme::APP_VERSION);
    let _ = writeln!(
        out,
        "os: {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let _ = writeln!(out, "time: {} UTC", iso8601(SystemTime::now()));
    let _ = writeln!(out, "thread: {}", thread_name());
    let _ = writeln!(out, "panic: {}", panic_message(info));
    if let Some(location) = info.location() {
        let _ = writeln!(
            out,
            "location: {}:{}:{}",
            location.file(),
            location.line(),
            location.column()
        );
    }
    let _ = writeln!(out, "\nbacktrace:\n{}", Backtrace::force_capture());
    out
}

fn panic_message<'a>(info: &'a std::panic::PanicHookInfo<'_>) -> &'a str {
    let payload = info.payload();
    if let Some(message) = payload.downcast_ref::<&str>() {
        message
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message
    } else {
        "<non-string panic payload>"
    }
}

fn thread_name() -> String {
    std::thread::current()
        .name()
        .map(str::to_owned)
        .unwrap_or_else(|| "<unnamed>".to_string())
}

fn write_report(report: &str) -> Option<PathBuf> {
    let dir = log_dir()?;
    write_report_in(&dir, report, SystemTime::now())
}

/// Write one report into `dir` and trim old ones. Split out from
/// [`write_report`] so the rotation is testable without touching the real
/// config directory.
fn write_report_in(dir: &Path, report: &str, now: SystemTime) -> Option<PathBuf> {
    fs::create_dir_all(dir).ok()?;
    let pid = std::process::id();
    let mut path = dir.join(format!("crash-{}-{pid}.log", compact_timestamp(now)));
    if OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .and_then(|mut file| file.write_all(report.as_bytes()))
        .is_err()
    {
        // Same second, same pid (restart in place): keep the report instead of
        // dropping it, with a unique suffix.
        path = dir.join(format!(
            "crash-{}-{pid}-{}.log",
            compact_timestamp(now),
            epoch_secs(now)
        ));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .ok()?;
        file.write_all(report.as_bytes()).ok()?;
    }
    rotate(dir);
    Some(path)
}

/// Keep only the newest [`MAX_REPORTS`] crash logs. File names sort in time
/// order, so a plain name sort is enough.
fn rotate(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut reports: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("crash-") && name.ends_with(".log"))
        })
        .collect();
    reports.sort();
    let excess = reports.len().saturating_sub(MAX_REPORTS);
    for path in reports.into_iter().take(excess) {
        let _ = fs::remove_file(path);
    }
}

fn epoch_secs(now: SystemTime) -> i64 {
    now.duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn iso8601(now: SystemTime) -> String {
    let (year, month, day, hour, minute, second) = parts_from_unix(epoch_secs(now));
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}")
}

fn compact_timestamp(now: SystemTime) -> String {
    let (year, month, day, hour, minute, second) = parts_from_unix(epoch_secs(now));
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

/// UTC calendar parts for a Unix timestamp. Hand-rolled so the crash path
/// needs no time-zone lookup or extra dependency (it runs while the process is
/// already aborting).
fn parts_from_unix(seconds: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    (
        year,
        month,
        day,
        (rest / 3_600) as u32,
        ((rest % 3_600) / 60) as u32,
        (rest % 60) as u32,
    )
}

/// Howard Hinnant's `civil_from_days`: days since 1970-01-01 to a proleptic
/// Gregorian date. Valid for the whole range used by `SystemTime`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_timestamps_convert_to_utc_calendar_parts() {
        assert_eq!(parts_from_unix(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(parts_from_unix(1_700_000_000), (2023, 11, 14, 22, 13, 20));
        // Leap day and the end of a leap year.
        assert_eq!(parts_from_unix(1_709_164_800), (2024, 2, 29, 0, 0, 0));
        assert_eq!(parts_from_unix(1_735_689_599), (2024, 12, 31, 23, 59, 59));
    }

    #[test]
    fn panic_hook_writes_a_report() {
        let dir = std::env::temp_dir().join(format!(
            "picviewer-crash-hook-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let previous_dir = std::env::var_os("PICVIEWER_CONFIG_DIR");
        // SAFETY: the crash tests are the only ones reading this variable in
        // this test binary, and they run one at a time under the default
        // harness only if explicitly filtered; the window is tiny anyway.
        unsafe { std::env::set_var("PICVIEWER_CONFIG_DIR", &dir) };

        let previous_hook = std::panic::take_hook();
        install();
        let panicked = std::panic::catch_unwind(|| panic!("crash hook test marker"));
        std::panic::set_hook(previous_hook);
        match previous_dir {
            Some(value) => unsafe { std::env::set_var("PICVIEWER_CONFIG_DIR", value) },
            None => unsafe { std::env::remove_var("PICVIEWER_CONFIG_DIR") },
        }
        assert!(panicked.is_err());

        let logs = dir.join("logs");
        let report = fs::read_dir(&logs)
            .expect("log directory")
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().starts_with("crash-"))
            .expect("crash report file");
        let text = fs::read_to_string(report.path()).expect("read report");
        assert!(text.contains("panic: crash hook test marker"), "{text}");
        // `file!()` uses the host separator: `\` on Windows, `/` elsewhere.
        assert!(
            text.contains("location: src/crash.rs:") || text.contains("location: src\\crash.rs:"),
            "{text}"
        );
        assert!(text.contains("backtrace:"), "{text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_are_written_and_rotated() {
        let dir = std::env::temp_dir().join(format!(
            "picviewer-crash-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let base = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        for offset in 0..(MAX_REPORTS as u64 + 2) {
            let now = base + std::time::Duration::from_secs(offset);
            write_report_in(&dir, "test report", now).expect("write report");
        }
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
            .collect();
        assert_eq!(names.len(), MAX_REPORTS, "{names:?}");
        assert!(names.iter().all(|name| name.starts_with("crash-")));
        // The newest timestamps survive.
        assert!(names.iter().any(|name| name.contains("20231114-221326")));
        assert!(!names.iter().any(|name| name.contains("20231114-221320")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_file_names_are_chronological() {
        let early = compact_timestamp(UNIX_EPOCH + std::time::Duration::from_secs(0));
        let late = compact_timestamp(UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));
        assert_eq!(early, "19700101-000000");
        assert_eq!(late, "20231114-221320");
        assert!(early < late);
    }
}
