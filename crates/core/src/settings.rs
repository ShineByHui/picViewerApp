//! Persistent options, modelled on qView's SettingsManager.
//!
//! Every option keeps qView's key and default value so the Settings dialog can
//! reproduce the upstream layout one-to-one. This module owns the preference
//! state and the on-disk format.

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{OnceLock, mpsc},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::shortcuts;

pub const CONFIG_DIR_NAME: &str = "picViewerApp";
pub const CONFIG_FILE_NAME: &str = "settings.json";

/// Minimum spacing between recents filesystem audits.
const RECENTS_AUDIT_INTERVAL: Duration = Duration::from_secs(2);

/// Entries kept in the per-file and per-folder recents lists.
const RECENT_LIMIT: usize = 10;

/// Folder that contains `path`; root-level paths group under an empty folder.
fn recent_folder(path: &str) -> PathBuf {
    Path::new(path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

/// Collapse a per-file recents list to one entry per folder: the first (most
/// recent) file of each folder, in activity order, capped at [`RECENT_LIMIT`].
fn latest_per_folder(recents: &[RecentFile]) -> Vec<RecentFile> {
    let mut seen = HashSet::new();
    let mut folders = Vec::new();
    for recent in recents {
        if seen.insert(recent_folder(&recent.path)) {
            folders.push(recent.clone());
            if folders.len() >= RECENT_LIMIT {
                break;
            }
        }
    }
    folders
}

enum SaveRequest {
    Write(Box<Preferences>),
    /// Acknowledge after every preceding write has hit disk.
    Flush(mpsc::SyncSender<()>),
}

static SAVE_TX: OnceLock<mpsc::Sender<SaveRequest>> = OnceLock::new();

/// Settings are written by one background thread. Debounced callers can queue
/// freely; the writer coalesces everything that arrived before it starts the
/// next disk write.
fn save_sender() -> &'static mpsc::Sender<SaveRequest> {
    SAVE_TX.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<SaveRequest>();
        let _ = std::thread::Builder::new()
            .name("picviewer-settings".into())
            .spawn(move || settings_writer(receiver));
        sender
    })
}

fn settings_writer(receiver: mpsc::Receiver<SaveRequest>) {
    let mut pending: Option<Preferences> = None;
    loop {
        match receiver.recv() {
            Ok(SaveRequest::Write(prefs)) => pending = Some(*prefs),
            Ok(SaveRequest::Flush(ack)) => {
                if let Some(prefs) = pending.take() {
                    prefs.write_to_disk();
                }
                let _ = ack.send(());
                continue;
            }
            Err(_) => {
                if let Some(prefs) = pending.take() {
                    prefs.write_to_disk();
                }
                return;
            }
        }

        // Drain anything already queued; only the newest snapshot is written.
        loop {
            match receiver.try_recv() {
                Ok(SaveRequest::Write(prefs)) => pending = Some(*prefs),
                Ok(SaveRequest::Flush(ack)) => {
                    if let Some(prefs) = pending.take() {
                        prefs.write_to_disk();
                    }
                    let _ = ack.send(());
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if let Some(prefs) = pending.take() {
                        prefs.write_to_disk();
                    }
                    return;
                }
            }
        }
        if let Some(prefs) = pending.take() {
            prefs.write_to_disk();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // Window
    #[serde(rename = "bgcolorenabled")]
    pub bg_color_enabled: bool,
    #[serde(rename = "bgcolor")]
    pub bg_color: String,
    #[serde(rename = "titlebarmode")]
    pub titlebar_mode: i32,
    #[serde(rename = "windowresizemode")]
    pub window_resize_mode: i32,
    #[serde(rename = "minwindowresizedpercentage")]
    pub min_window_resized_percentage: i32,
    #[serde(rename = "maxwindowresizedpercentage")]
    pub max_window_resized_percentage: i32,
    #[serde(rename = "hidetitlebar")]
    pub hide_titlebar: bool,
    // Extra key (not in qView): see-through percent of the macOS glass title
    // bar tint; 0 = opaque, 100 = fully transparent.
    #[serde(rename = "titlebartransparency")]
    pub titlebar_transparency: i32,
    #[serde(rename = "forcedarkmode")]
    pub force_dark_mode: bool,
    #[serde(rename = "quitonlastwindow")]
    pub quit_on_last_window: bool,
    #[serde(rename = "menubarenabled")]
    pub menu_bar_enabled: bool,
    #[serde(rename = "fullscreendetails")]
    pub fullscreen_details: bool,
    #[serde(rename = "ctrldragwindow")]
    pub ctrl_drag_window: bool,
    // Extra key (not in qView): Picview-style guide page fixing the window to
    // its designed size while no image is open. Off means the guide page fills
    // whatever window size the user has.
    #[serde(rename = "guidefixedsizeenabled")]
    pub guide_fixed_size_enabled: bool,

    // Image
    #[serde(rename = "filteringenabled")]
    pub filtering_enabled: bool,
    #[serde(rename = "scalingenabled")]
    pub scaling_enabled: bool,
    #[serde(rename = "scalingtwoenabled")]
    pub scaling_two_enabled: bool,
    #[serde(rename = "scalefactor")]
    pub scale_factor: i32,
    #[serde(rename = "scrollzoom")]
    pub scroll_zoom: i32,
    #[serde(rename = "fractionalzoom")]
    pub fractional_zoom: bool,
    #[serde(rename = "cursorzoom")]
    pub cursor_zoom: bool,
    #[serde(rename = "cropmode")]
    pub crop_mode: i32,
    #[serde(rename = "pastactualsizeenabled")]
    pub past_actual_size_enabled: bool,
    #[serde(rename = "colorspaceconversion")]
    pub color_space_conversion: i32,
    // Extra key (not in qView): Picview-style overview thumbnail while the
    // image is zoomed past the window.
    #[serde(rename = "navigatorenabled")]
    pub navigator_enabled: bool,
    // Extra key (not in qView): Picview-style floating quick action bar along
    // the bottom of the viewer.
    #[serde(rename = "quickbarenabled")]
    pub quick_bar_enabled: bool,
    // Extra key (not in qView): Picview-style thumbnail sidebar along the left
    // edge of the viewer.
    #[serde(rename = "sidebarenabled")]
    pub sidebar_enabled: bool,

    // Miscellaneous
    #[serde(rename = "language")]
    pub language: String,
    #[serde(rename = "sortmode")]
    pub sort_mode: i32,
    #[serde(rename = "sortdescending")]
    pub sort_descending: bool,
    #[serde(rename = "preloadingmode")]
    pub preloading_mode: i32,
    #[serde(rename = "loopfoldersenabled")]
    pub loop_folders_enabled: bool,
    #[serde(rename = "slideshowreversed")]
    pub slideshow_reversed: bool,
    #[serde(rename = "slideshowtimer")]
    pub slideshow_timer: f64,
    /// Project-specific: the seconds Restore Defaults resets the slideshow
    /// timer to. Kept separate from `slideshowtimer` so the reset target is
    /// user-configurable.
    #[serde(rename = "slideshowtimerdefault")]
    pub slideshow_timer_default: f64,
    #[serde(rename = "afterdelete")]
    pub after_delete: i32,
    #[serde(rename = "askdelete")]
    pub ask_delete: bool,
    #[serde(rename = "allowmimecontentdetection")]
    pub allow_mime_content_detection: bool,
    #[serde(rename = "saverecents")]
    pub save_recents: bool,
    // Extra key (not in qView): feeds the macOS Dock / Apple menu recent
    // documents list.
    #[serde(rename = "systemrecents")]
    pub system_recents: bool,
    #[serde(rename = "skiphidden")]
    pub skip_hidden: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            bg_color_enabled: true,
            bg_color: "#212121".to_string(),
            titlebar_mode: 3,
            window_resize_mode: 1,
            min_window_resized_percentage: 20,
            max_window_resized_percentage: 70,
            hide_titlebar: false,
            titlebar_transparency: 20,
            force_dark_mode: false,
            quit_on_last_window: true,
            menu_bar_enabled: true,
            fullscreen_details: false,
            ctrl_drag_window: false,
            guide_fixed_size_enabled: false,

            filtering_enabled: true,
            scaling_enabled: true,
            scaling_two_enabled: true,
            scale_factor: 25,
            scroll_zoom: 1,
            fractional_zoom: false,
            cursor_zoom: true,
            crop_mode: 0,
            past_actual_size_enabled: true,
            color_space_conversion: 1,
            navigator_enabled: true,
            quick_bar_enabled: true,
            sidebar_enabled: true,

            language: "zh_Hans".to_string(),
            sort_mode: 0,
            sort_descending: false,
            preloading_mode: 1,
            loop_folders_enabled: false,
            slideshow_reversed: false,
            slideshow_timer: 0.3,
            slideshow_timer_default: 0.3,
            after_delete: 2,
            ask_delete: true,
            allow_mime_content_detection: false,
            save_recents: true,
            system_recents: false,
            skip_hidden: true,
        }
    }
}

impl Settings {
    /// Background painted behind the image. qView falls back to the window
    /// background when the custom colour is disabled.
    pub fn background_rgb(&self) -> u32 {
        if self.bg_color_enabled {
            parse_hex_color(&self.bg_color).unwrap_or(crate::consts::VIEWER_BG)
        } else {
            crate::consts::VIEWER_BG
        }
    }

    /// Alpha byte for the macOS glass title bar tint. `titlebar_transparency`
    /// is a see-through percent: 0 keeps the bar opaque, 100 fully clear.
    pub fn titlebar_glass_alpha(&self) -> u32 {
        let transparency = self.titlebar_transparency.clamp(0, 100);
        ((100 - transparency) as u32 * 255 + 50) / 100
    }

    pub fn titlebar_mode_name(&self) -> &'static str {
        match self.titlebar_mode {
            0 => "Basic",
            1 => "Minimal",
            2 => "Practical",
            3 => "Verbose",
            _ => "Minimal",
        }
    }

    pub fn ctrl_drag_key_name(&self) -> String {
        crate::platform::current()
            .primary_modifier_label()
            .to_string()
    }
}

pub fn parse_hex_color(value: &str) -> Option<u32> {
    let value = value.trim().trim_start_matches('#');
    u32::from_str_radix(value, 16)
        .ok()
        .map(|color| color & 0xFFFFFF)
}

pub fn format_hex_color(color: u32) -> String {
    format!("#{:06X}", color & 0xFFFFFF)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecentFile {
    pub name: String,
    pub path: String,
}

impl RecentFile {
    pub fn new(path: impl Into<String>) -> Self {
        let path = path.into();
        let name = Path::new(&path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&path)
            .to_string();
        Self { name, path }
    }
}

/// One entry of the File menu's recent-folders submenu: a folder from
/// `folder_recents` together with the last file opened from it (the same
/// pairing the guide page's strip shows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentFolder {
    /// Menu label: the folder's name, or its full path when two folders
    /// share a name.
    pub name: String,
    /// Folder path; used for the folder icon.
    pub folder: String,
    /// Last file opened in that folder; choosing the entry reopens it.
    pub last_file: String,
}

/// Menu label for a folder: its last path component, or the full path for
/// roots (drive roots, UNC shares, `/`) where there is none.
fn folder_display_name(folder: &Path) -> String {
    folder
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_else(|| folder.to_str().unwrap_or_default())
        .to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// x/y/width/height are the frame to restore to; the window opens
    /// maximized when this is set. Older configs lack the key.
    #[serde(default)]
    pub maximized: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub options: Settings,
    pub shortcuts: BTreeMap<String, Vec<String>>,
    pub recents: Vec<RecentFile>,
    /// One entry per folder: the last file opened in each of the ten most
    /// recently used folders. The guide page's recent strip reads this list
    /// directly, so browsing many files in one folder cannot push the other
    /// folders out (the per-file `recents` list only holds ten files).
    #[serde(default)]
    pub folder_recents: Vec<RecentFile>,
    pub first_launch: bool,
    pub window_geometry: Option<WindowGeometry>,
    /// Directory last used by an open/save dialog, mirroring qView's
    /// `lastFileDialogDir`.
    pub last_file_dialog_dir: Option<String>,
    /// JPEG quality last chosen in the export dialog (1-100), reused as the
    /// default for later exports and crop overwrites.
    #[serde(default = "default_export_jpeg_quality")]
    pub export_jpeg_quality: u8,
    /// Set when the settings file could not be parsed. Not persisted; the
    /// startup code shows it once and clears it.
    #[serde(skip)]
    pub config_warning: Option<String>,
    /// Last time the recents list was checked against the filesystem.
    #[serde(skip)]
    last_recents_audit: Option<Instant>,
    /// True while a background recents audit is running.
    #[serde(skip)]
    recents_audit_inflight: bool,
}

fn default_export_jpeg_quality() -> u8 {
    crate::exporter::DEFAULT_JPEG_QUALITY
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            options: Settings::default(),
            shortcuts: shortcuts::default_map(),
            recents: Vec::new(),
            folder_recents: Vec::new(),
            first_launch: false,
            window_geometry: None,
            last_file_dialog_dir: None,
            export_jpeg_quality: default_export_jpeg_quality(),
            config_warning: None,
            last_recents_audit: None,
            recents_audit_inflight: false,
        }
    }
}

impl Preferences {
    pub fn load() -> Self {
        let Some(path) = config_path() else {
            return Self::default();
        };
        match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Self>(&bytes) {
                Ok(mut prefs) => {
                    prefs.normalize();
                    prefs
                }
                Err(error) => {
                    let warning = match backup_corrupt_config(&path) {
                        Ok(backup) => {
                            crate::log_warn!(
                                "could not parse {}: {error}; moved it to {}",
                                path.display(),
                                backup.display()
                            );
                            format!(
                                "The settings file could not be read. A backup was saved as {} and default settings were restored.",
                                backup.display()
                            )
                        }
                        Err(backup_error) => {
                            crate::log_error!(
                                "could not parse {} ({error}) or back it up ({backup_error})",
                                path.display()
                            );
                            format!(
                                "The settings file could not be read ({error}) or backed up ({backup_error}). Default settings were restored."
                            )
                        }
                    };
                    Self {
                        config_warning: Some(warning),
                        ..Self::default()
                    }
                }
            },
            Err(error) => {
                let mut prefs = Self::default();
                // First launch without a config: import qView's settings and
                // recents once, so switching viewers keeps the user's setup.
                if error.kind() == std::io::ErrorKind::NotFound
                    && crate::migration::import_into(&mut prefs)
                {
                    prefs.audit_recents();
                    crate::log_info!(
                        "imported qView settings and {} recent file(s)",
                        prefs.recents.len()
                    );
                    prefs.save();
                }
                prefs
            }
        }
    }

    /// Normalize parts that can gain entries between releases (shortcuts) and
    /// give the recents list its periodic filesystem audit.
    fn normalize(&mut self) {
        self.ensure_shortcuts();
        self.audit_recents();
    }

    fn ensure_shortcuts(&mut self) {
        // Start from defaults, then apply whatever the user has saved. This
        // keeps shortcuts added by newer builds visible and drops unknown keys.
        let mut effective = shortcuts::default_map();
        for def in shortcuts::DEFS {
            if let Some(values) = self.shortcuts.get(def.key) {
                effective.insert(def.key.to_string(), values.clone());
            }
        }
        self.shortcuts = effective;
    }

    /// Queue a snapshot for the background writer.
    pub fn save(&self) {
        if save_sender()
            .send(SaveRequest::Write(Box::new(self.clone())))
            .is_err()
        {
            // Writer thread is gone; fall back so settings are not lost.
            self.write_to_disk();
        }
    }

    /// Wait until every queued snapshot has been written.
    ///
    /// Call this right before quitting: the writer runs on its own thread, so
    /// a process exit could otherwise drop the last save.
    pub fn flush() {
        let (ack_tx, ack_rx) = mpsc::sync_channel(0);
        if save_sender().send(SaveRequest::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
    }

    fn write_to_disk(&self) {
        let Some(path) = config_path() else {
            return;
        };
        if let Some(parent) = path.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            crate::log_error!("could not create {}: {error}", parent.display());
            return;
        }
        let Ok(json) = serde_json::to_string_pretty(self) else {
            return;
        };
        let tmp = path.with_extension("json.tmp");
        let write = || -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
            fs::rename(&tmp, &path)?;
            Ok(())
        };
        if let Err(error) = write() {
            crate::log_error!("could not save {}: {error}", path.display());
        }
    }

    pub fn add_recent(&mut self, path: &str) {
        if !self.options.save_recents {
            return;
        }
        let entry = RecentFile::new(path);
        self.recents.retain(|recent| recent.path != entry.path);
        self.recents.insert(0, entry.clone());
        self.recents.truncate(RECENT_LIMIT);
        self.folder_recents
            .retain(|recent| recent_folder(&recent.path) != recent_folder(&entry.path));
        self.folder_recents.insert(0, entry);
        self.folder_recents.truncate(RECENT_LIMIT);
    }

    /// Folders from the per-folder recents history, most recent first.
    pub fn recent_folders(&self) -> Vec<RecentFolder> {
        let folders: Vec<PathBuf> = self
            .folder_recents
            .iter()
            .map(|recent| recent_folder(&recent.path))
            .collect();
        let names: Vec<String> = folders
            .iter()
            .map(|folder| folder_display_name(folder))
            .collect();
        folders
            .iter()
            .zip(&names)
            .zip(&self.folder_recents)
            .map(|((folder, base), recent)| {
                // Same-named folders from different parents would read as
                // duplicates in the menu; fall back to the full path for them.
                let duplicated = names.iter().filter(|other| *other == base).count() > 1;
                let name = if duplicated {
                    folder.to_string_lossy().into_owned()
                } else {
                    base.clone()
                };
                RecentFolder {
                    name,
                    folder: folder.to_string_lossy().into_owned(),
                    last_file: recent.path.clone(),
                }
            })
            .collect()
    }

    /// Forget every trace of recently opened files.
    ///
    /// The dialog's remembered folder is history in everything but name: it
    /// is the folder of the last file picked in a dialog (or the folder last
    /// saved to). Clearing recents has to drop it too, otherwise the next
    /// dialog still starts in — and probes — a folder the user just cleared,
    /// typically a sleeping network share. qView keeps `lastFileDialogDir`
    /// when its Clear Menu runs; this is a deliberate deviation.
    pub fn clear_recents(&mut self) {
        self.recents.clear();
        self.folder_recents.clear();
        self.last_file_dialog_dir = None;
    }

    /// Fill the per-folder list from the per-file list when it is still empty.
    /// The qView import only carries `recents`.
    pub(crate) fn seed_folder_recents(&mut self) {
        if self.folder_recents.is_empty() && !self.recents.is_empty() {
            self.folder_recents = latest_per_folder(&self.recents);
        }
    }

    /// Audit at most once per interval. Used by the context menu, which needs
    /// a current list immediately; regular menu refreshes use the background
    /// [`Preferences::begin_recents_audit`] path instead.
    pub fn audit_recents_if_due(&mut self) {
        let now = Instant::now();
        if self
            .last_recents_audit
            .is_some_and(|last| now.duration_since(last) < RECENTS_AUDIT_INTERVAL)
        {
            return;
        }
        self.last_recents_audit = Some(now);
        self.audit_recents();
    }

    /// Snapshot the recents paths for a background audit, or return `None`
    /// when one is already running / not due. If recents are disabled the list
    /// is cleared here so the caller's menu build sees the change.
    pub fn begin_recents_audit(&mut self) -> Option<Vec<String>> {
        if !self.options.save_recents {
            self.recents.clear();
            self.folder_recents.clear();
            return None;
        }
        if self.recents_audit_inflight {
            return None;
        }
        let now = Instant::now();
        if self
            .last_recents_audit
            .is_some_and(|last| now.duration_since(last) < RECENTS_AUDIT_INTERVAL)
        {
            return None;
        }
        self.recents_audit_inflight = true;
        // The per-folder list can hold files that have already fallen out of
        // the ten-entry per-file list, so audit both.
        Some(
            self.recents
                .iter()
                .chain(self.folder_recents.iter())
                .map(|recent| recent.path.clone())
                .collect(),
        )
    }

    /// Apply a background audit's result. Returns whether the menu contents
    /// changed and therefore need to be rebuilt.
    pub fn finish_recents_audit(&mut self, existing: &HashSet<String>) -> bool {
        self.recents_audit_inflight = false;
        self.last_recents_audit = Some(Instant::now());
        let before = (self.recents.len(), self.folder_recents.len());
        let mut seen = HashSet::new();
        self.recents
            .retain(|recent| existing.contains(&recent.path) && seen.insert(recent.path.clone()));
        self.recents.truncate(RECENT_LIMIT);
        let mut seen_folders = HashSet::new();
        self.folder_recents.retain(|recent| {
            existing.contains(&recent.path) && seen_folders.insert(recent_folder(&recent.path))
        });
        self.folder_recents.truncate(RECENT_LIMIT);
        before != (self.recents.len(), self.folder_recents.len())
    }

    /// Match qView's recents audit: remove missing files and duplicates, then
    /// enforce the ten-item limit. The per-folder list follows the same rule.
    pub fn audit_recents(&mut self) {
        if !self.options.save_recents {
            self.recents.clear();
            self.folder_recents.clear();
            return;
        }
        let mut seen = HashSet::new();
        self.recents
            .retain(|recent| Path::new(&recent.path).is_file() && seen.insert(recent.path.clone()));
        self.recents.truncate(RECENT_LIMIT);
        let mut seen_folders = HashSet::new();
        self.folder_recents.retain(|recent| {
            Path::new(&recent.path).is_file() && seen_folders.insert(recent_folder(&recent.path))
        });
        self.folder_recents.truncate(RECENT_LIMIT);
    }
}

/// Move an unreadable settings file out of the way so the next save does not
/// destroy whatever the user had. Returns the backup path.
fn backup_corrupt_config(path: &Path) -> std::io::Result<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let backup = path.with_extension(format!("json.corrupt-{stamp}"));
    fs::rename(path, &backup)?;
    Ok(backup)
}

pub fn config_path() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("PICVIEWER_CONFIG_DIR") {
        return Some(PathBuf::from(dir).join(CONFIG_FILE_NAME));
    }
    let base = crate::platform::current().config_dir()?;
    Some(base.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME))
}

/// Serializes tests that point `PICVIEWER_CONFIG_DIR` at a scratch directory.
///
/// The variable is process-wide, so two tests in one binary would otherwise
/// replace each other's directory mid-run. Integration-test binaries are
/// separate processes, so one process-wide lock covers them too; every test
/// that boots the app holds the guard for its whole body (see
/// `tests/common::init_app`).
///
/// Not `#[cfg(test)]`: integration tests link the library built without it.
#[doc(hidden)]
pub fn config_env_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Language entries mirroring qView's bundled translations.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("system", "System Language"),
    ("en", "English (en)"),
    ("zh_Hans", "简体中文 (zh_Hans)"),
    ("zh_Hant", "繁體中文 (zh_Hant)"),
    ("bg", "Български (bg)"),
    ("bn", "বাংলা (bn)"),
    ("cs", "Čeština (cs)"),
    ("de", "Deutsch (de)"),
    ("es", "Español (es)"),
    ("et", "Eesti (et)"),
    ("fr", "Français (fr)"),
    ("gl", "Galego (gl)"),
    ("hr", "Hrvatski (hr)"),
    ("hu", "Magyar (hu)"),
    ("id", "Bahasa Indonesia (id)"),
    ("is", "Íslenska (is)"),
    ("it", "Italiano (it)"),
    ("ja", "日本語 (ja)"),
    ("kmr", "Kurdî (kmr)"),
    ("ko", "한국어 (ko)"),
    ("nb_NO", "Norsk Bokmål (nb_NO)"),
    ("nl", "Nederlands (nl)"),
    ("pl", "Polski (pl)"),
    ("pt_BR", "Português do Brasil (pt_BR)"),
    ("pt_PT", "Português (pt_PT)"),
    ("ru", "Русский (ru)"),
    ("sv", "Svenska (sv)"),
    ("tr", "Türkçe (tr)"),
    ("uk", "Українська (uk)"),
    ("vi", "Tiếng Việt (vi)"),
];

pub fn language_index(code: &str) -> usize {
    LANGUAGES
        .iter()
        .position(|(id, _)| *id == code)
        .unwrap_or(0)
}

pub const WINDOW_RESIZE_MODES: &[&str] = &["Never", "When launching", "When opening images"];
pub const TITLEBAR_MODES: &[&str] = &["Basic", "Minimal", "Practical", "Verbose"];
pub const SCROLL_ZOOM_MODES: &[&str] = &["Zoom", "Auto", "Scroll"];
pub const CROP_MODES: &[&str] = &["Fit whole image", "Fit height", "Fit width"];
pub const COLOR_SPACE_MODES: &[&str] = &["Disabled", "Auto-detect", "sRGB", "Display P3"];
pub const SORT_MODES: &[&str] = &[
    "Name",
    "Date Modified",
    "Date Created",
    "Size",
    "Type",
    "Random",
    "Date Taken",
];
pub const PRELOADING_MODES: &[&str] = &["Disabled", "Adjacent", "Extended"];
pub const SLIDESHOW_DIRECTIONS: &[&str] = &["Forward", "Backward"];
pub const AFTER_DELETE_MODES: &[&str] = &["Move Back", "Do Nothing", "Move Forward"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_simplified_chinese() {
        assert_eq!(Settings::default().language, "zh_Hans");
    }

    #[test]
    fn window_geometry_without_maximized_reads_as_windowed() {
        // Configs written before the maximized flag existed must still load.
        let geometry: WindowGeometry =
            serde_json::from_str(r#"{"x":400.0,"y":200.0,"width":900.0,"height":700.0}"#).unwrap();
        assert!(!geometry.maximized);
        let json = serde_json::to_string(&geometry).unwrap();
        assert!(json.contains(r#""maximized":false"#));
    }

    #[test]
    fn defaults_to_verbose_titlebar_and_no_folder_loop() {
        // Deliberate deviation from qView (1 / true): own product defaults.
        let settings = Settings::default();
        assert_eq!(settings.titlebar_mode, 3);
        assert!(!settings.loop_folders_enabled);
    }

    #[test]
    fn quits_when_the_last_window_closes_by_default() {
        // Deliberate deviation from qView (false): closing the last window
        // should end the app without digging into settings first.
        assert!(Settings::default().quit_on_last_window);
    }

    #[test]
    fn force_dark_mode_defaults_to_off() {
        // Off follows the system appearance like qView; Restore Defaults
        // rebuilds from this same default, so the checkbox clears there too.
        assert!(!Settings::default().force_dark_mode);
    }

    #[test]
    fn system_recents_defaults_off_and_round_trips() {
        assert!(!Settings::default().system_recents);
        let missing: Settings = serde_json::from_str(r#"{"saverecents":true}"#).unwrap();
        assert!(!missing.system_recents);
        let json = serde_json::to_string(&Settings {
            system_recents: true,
            ..Settings::default()
        })
        .unwrap();
        assert!(json.contains(r#""systemrecents":true"#));
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert!(parsed.system_recents);
    }

    #[test]
    fn navigator_defaults_on_and_round_trips() {
        assert!(Settings::default().navigator_enabled);
        let missing: Settings = serde_json::from_str(r#"{"filteringenabled":true}"#).unwrap();
        assert!(missing.navigator_enabled);
        let json = serde_json::to_string(&Settings {
            navigator_enabled: false,
            ..Settings::default()
        })
        .unwrap();
        assert!(json.contains(r#""navigatorenabled":false"#));
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert!(!parsed.navigator_enabled);
    }

    #[test]
    fn titlebar_transparency_defaults_twenty_and_maps_to_alpha() {
        let settings = Settings::default();
        assert_eq!(settings.titlebar_transparency, 20);
        assert_eq!(settings.titlebar_glass_alpha(), 204);
        assert_eq!(
            Settings {
                titlebar_transparency: 0,
                ..Settings::default()
            }
            .titlebar_glass_alpha(),
            255
        );
        assert_eq!(
            Settings {
                titlebar_transparency: 100,
                ..Settings::default()
            }
            .titlebar_glass_alpha(),
            0
        );
        assert_eq!(
            Settings {
                titlebar_transparency: 500,
                ..Settings::default()
            }
            .titlebar_glass_alpha(),
            0
        );
        let missing: Settings = serde_json::from_str(r#"{"hidetitlebar":false}"#).unwrap();
        assert_eq!(missing.titlebar_transparency, 20);
        let json = serde_json::to_string(&Settings {
            titlebar_transparency: 20,
            ..Settings::default()
        })
        .unwrap();
        assert!(json.contains(r#""titlebartransparency":20"#));
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.titlebar_transparency, 20);
    }

    #[test]
    fn quick_bar_defaults_on_and_round_trips() {
        assert!(Settings::default().quick_bar_enabled);
        let missing: Settings = serde_json::from_str(r#"{"navigatorenabled":true}"#).unwrap();
        assert!(missing.quick_bar_enabled);
        let json = serde_json::to_string(&Settings {
            quick_bar_enabled: false,
            ..Settings::default()
        })
        .unwrap();
        assert!(json.contains(r#""quickbarenabled":false"#));
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert!(!parsed.quick_bar_enabled);
    }

    #[test]
    fn sidebar_defaults_on_and_round_trips() {
        assert!(Settings::default().sidebar_enabled);
        let missing: Settings = serde_json::from_str(r#"{"quickbarenabled":true}"#).unwrap();
        assert!(missing.sidebar_enabled);
        let json = serde_json::to_string(&Settings {
            sidebar_enabled: false,
            ..Settings::default()
        })
        .unwrap();
        assert!(json.contains(r#""sidebarenabled":false"#));
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert!(!parsed.sidebar_enabled);
    }

    #[test]
    fn guide_fixed_size_defaults_off_and_round_trips() {
        assert!(!Settings::default().guide_fixed_size_enabled);
        let missing: Settings = serde_json::from_str(r#"{"sidebarenabled":true}"#).unwrap();
        assert!(!missing.guide_fixed_size_enabled);
        let json = serde_json::to_string(&Settings {
            guide_fixed_size_enabled: true,
            ..Settings::default()
        })
        .unwrap();
        assert!(json.contains(r#""guidefixedsizeenabled":true"#));
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert!(parsed.guide_fixed_size_enabled);
    }

    #[test]
    fn slideshow_defaults_to_03_seconds_and_round_trips() {
        // Deliberate deviation from qView (5s): own product default.
        let settings = Settings::default();
        assert_eq!(settings.slideshow_timer, 0.3);
        assert_eq!(settings.slideshow_timer_default, 0.3);
        let missing: Settings = serde_json::from_str(r#"{"slideshowtimer":3.5}"#).unwrap();
        assert_eq!(missing.slideshow_timer, 3.5);
        assert_eq!(missing.slideshow_timer_default, 0.3);
        let json = serde_json::to_string(&Settings {
            slideshow_timer_default: 2.5,
            ..Settings::default()
        })
        .unwrap();
        assert!(json.contains(r#""slideshowtimerdefault":2.5"#));
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.slideshow_timer_default, 2.5);
    }

    #[test]
    fn chinese_follows_english_in_the_language_list() {
        let english = language_index("en");
        assert_eq!(language_index("system"), 0);
        assert_eq!(language_index("zh_Hans"), english + 1);
        assert_eq!(language_index("zh_Hant"), english + 2);
    }

    #[test]
    fn recents_audit_drops_missing_files_and_duplicates() {
        let path =
            std::env::temp_dir().join(format!("picviewer-recents-test-{}.png", std::process::id()));
        fs::write(&path, b"x").unwrap();

        let mut prefs = Preferences {
            recents: vec![
                RecentFile::new(path.display().to_string()),
                RecentFile::new(path.display().to_string()),
                RecentFile::new("/definitely/missing/picviewer.png"),
            ],
            ..Default::default()
        };
        prefs.audit_recents();
        assert_eq!(prefs.recents.len(), 1);
        assert_eq!(prefs.recents[0].path, path.display().to_string());

        let _ = fs::remove_file(path);
    }

    #[test]
    fn save_is_flushed_to_disk() {
        let _env = config_env_guard();
        let dir =
            std::env::temp_dir().join(format!("picviewer-settings-save-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let previous = std::env::var_os("PICVIEWER_CONFIG_DIR");
        // SAFETY: the guard keeps every other env-touching test out.
        unsafe {
            std::env::set_var("PICVIEWER_CONFIG_DIR", &dir);
        }

        let prefs = Preferences {
            options: Settings {
                language: "de".to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        prefs.save();
        Preferences::flush();

        let path = config_path().expect("config path");
        let saved: Preferences = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(saved.options.language, "de");

        match previous {
            Some(value) => unsafe { std::env::set_var("PICVIEWER_CONFIG_DIR", value) },
            None => unsafe { std::env::remove_var("PICVIEWER_CONFIG_DIR") },
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn loaded_configs_fill_missing_shortcuts_and_drop_unknown_ones() {
        let mut prefs: Preferences =
            serde_json::from_str(r#"{"shortcuts":{"flip":["cmd-f"],"removed":["x"]}}"#).unwrap();
        prefs.normalize();

        assert_eq!(
            prefs.shortcuts.get("flip"),
            Some(&vec!["cmd-f".to_string()])
        );
        assert!(prefs.shortcuts.contains_key("find"));
        assert!(!prefs.shortcuts.contains_key("removed"));
    }

    #[test]
    fn export_quality_defaults_and_round_trips() {
        let prefs: Preferences = serde_json::from_str("{}").unwrap();
        assert_eq!(
            prefs.export_jpeg_quality,
            crate::exporter::DEFAULT_JPEG_QUALITY
        );
        let json = serde_json::to_string(&Preferences {
            export_jpeg_quality: 100,
            ..Preferences::default()
        })
        .unwrap();
        assert!(json.contains(r#""export_jpeg_quality":100"#));
    }

    #[test]
    fn unreadable_config_is_moved_aside() {
        let dir = std::env::temp_dir().join(format!(
            "picviewer-corrupt-settings-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CONFIG_FILE_NAME);
        fs::write(&path, b"not json").unwrap();

        let backup = backup_corrupt_config(&path).expect("backup");
        assert!(!path.exists());
        assert!(backup.exists());
        assert!(
            backup
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("settings.json.corrupt-"))
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn background_recents_audit_prunes_missing_entries() {
        let path = std::env::temp_dir().join(format!(
            "picviewer-recents-background-{}.png",
            std::process::id()
        ));
        fs::write(&path, b"x").unwrap();

        let mut prefs = Preferences {
            recents: vec![
                RecentFile::new(path.display().to_string()),
                RecentFile::new("/definitely/missing/picviewer-background.png"),
            ],
            ..Default::default()
        };
        let paths = prefs.begin_recents_audit().expect("audit should be due");
        assert!(prefs.recents_audit_inflight);
        assert!(prefs.begin_recents_audit().is_none(), "only one at a time");

        let existing: std::collections::HashSet<String> = paths
            .into_iter()
            .filter(|path| Path::new(path).is_file())
            .collect();
        assert!(prefs.finish_recents_audit(&existing));
        assert_eq!(prefs.recents.len(), 1);
        assert!(!prefs.recents_audit_inflight);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn recents_audit_is_throttled() {
        let path = std::env::temp_dir().join(format!(
            "picviewer-recents-throttle-{}.png",
            std::process::id()
        ));
        fs::write(&path, b"x").unwrap();

        let mut prefs = Preferences {
            recents: vec![RecentFile::new(path.display().to_string())],
            ..Default::default()
        };
        prefs.audit_recents_if_due();
        assert_eq!(prefs.recents.len(), 1);

        prefs.recents.push(RecentFile::new(
            "/definitely/missing/picviewer-throttle.png",
        ));
        prefs.audit_recents_if_due();
        assert_eq!(
            prefs.recents.len(),
            2,
            "the second audit within the interval is skipped"
        );

        prefs.last_recents_audit = None;
        prefs.audit_recents_if_due();
        assert_eq!(prefs.recents.len(), 1);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn recents_audit_clears_when_disabled() {
        let mut prefs = Preferences {
            options: Settings {
                save_recents: false,
                ..Default::default()
            },
            recents: vec![RecentFile::new("/tmp/picviewer-old.png")],
            folder_recents: vec![RecentFile::new("/tmp/picviewer-old-folder.png")],
            ..Default::default()
        };
        prefs.audit_recents();
        assert!(prefs.recents.is_empty());
        assert!(prefs.folder_recents.is_empty());

        prefs
            .recents
            .push(RecentFile::new("/tmp/picviewer-old.png"));
        prefs
            .folder_recents
            .push(RecentFile::new("/tmp/picviewer-old-folder.png"));
        assert!(prefs.begin_recents_audit().is_none());
        assert!(prefs.recents.is_empty());
        assert!(prefs.folder_recents.is_empty());
    }

    #[test]
    fn folder_recents_keep_the_latest_file_of_each_folder() {
        let mut prefs = Preferences::default();
        prefs.add_recent("/a/1.png");
        prefs.add_recent("/b/1.png");
        prefs.add_recent("/a/2.png");

        let paths: Vec<&str> = prefs
            .folder_recents
            .iter()
            .map(|recent| recent.path.as_str())
            .collect();
        assert_eq!(paths, ["/a/2.png", "/b/1.png"]);
    }

    #[test]
    fn browsing_one_folder_does_not_evict_other_folders_from_the_guide_strip() {
        let mut prefs = Preferences::default();
        prefs.add_recent("/b/cover.png");
        for index in 0..15 {
            prefs.add_recent(&format!("/a/{index}.png"));
        }

        // The per-file list is saturated by the folder being browsed...
        assert_eq!(prefs.recents.len(), RECENT_LIMIT);
        assert!(
            prefs
                .recents
                .iter()
                .all(|recent| recent.path.starts_with("/a/"))
        );
        // ...but the per-folder list still holds the other folder.
        let paths: Vec<&str> = prefs
            .folder_recents
            .iter()
            .map(|recent| recent.path.as_str())
            .collect();
        assert_eq!(paths, ["/a/14.png", "/b/cover.png"]);
    }

    #[test]
    fn clearing_recents_also_forgets_the_remembered_dialog_directory() {
        let mut prefs = Preferences {
            last_file_dialog_dir: Some(r"\\192.168.5.13\Public\5\pic".to_string()),
            ..Default::default()
        };
        prefs.add_recent("/tmp/a/1.png");
        prefs.add_recent("/tmp/b/2.png");
        assert_eq!(prefs.recents.len(), 2);
        assert_eq!(prefs.folder_recents.len(), 2);

        prefs.clear_recents();

        assert!(prefs.recents.is_empty());
        assert!(prefs.folder_recents.is_empty());
        assert_eq!(prefs.last_file_dialog_dir, None);
    }

    #[test]
    fn folder_recents_cap_at_ten_folders() {
        let mut prefs = Preferences::default();
        for index in 0..30 {
            prefs.add_recent(&format!("/dir{index}/1.png"));
        }
        assert_eq!(prefs.folder_recents.len(), RECENT_LIMIT);
        assert_eq!(prefs.folder_recents[0].path, "/dir29/1.png");
        assert_eq!(prefs.folder_recents[RECENT_LIMIT - 1].path, "/dir20/1.png");
    }

    #[test]
    fn background_audit_prunes_folder_recents_outside_the_file_list() {
        let path =
            std::env::temp_dir().join(format!("picviewer-folder-audit-{}.png", std::process::id()));
        fs::write(&path, b"x").unwrap();
        let existing_path = path.display().to_string();
        let mut prefs = Preferences {
            // The per-folder entry no longer appears in the per-file list.
            recents: vec![RecentFile::new(
                "/definitely/missing/picviewer-recent-only.png",
            )],
            folder_recents: vec![
                RecentFile::new(existing_path.clone()),
                RecentFile::new("/definitely/missing/picviewer-folder-only.png"),
            ],
            ..Default::default()
        };

        let paths = prefs.begin_recents_audit().expect("audit should be due");
        assert!(paths.contains(&existing_path));
        assert!(paths.contains(&"/definitely/missing/picviewer-folder-only.png".to_string()));
        let existing: HashSet<String> = paths
            .into_iter()
            .filter(|path| Path::new(path).is_file())
            .collect();
        assert!(prefs.finish_recents_audit(&existing));
        assert!(prefs.recents.is_empty());
        let remaining: Vec<&str> = prefs
            .folder_recents
            .iter()
            .map(|recent| recent.path.as_str())
            .collect();
        assert_eq!(remaining, [existing_path.as_str()]);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn recent_folders_pair_each_folder_with_its_last_file() {
        let mut prefs = Preferences::default();
        prefs.add_recent("/a/1.png");
        prefs.add_recent("/b/1.png");
        prefs.add_recent("/a/2.png");

        let folders = prefs.recent_folders();
        assert_eq!(folders.len(), 2);
        assert_eq!(folders[0].name, "a");
        assert_eq!(folders[0].folder, "/a");
        assert_eq!(folders[0].last_file, "/a/2.png");
        assert_eq!(folders[1].name, "b");
        assert_eq!(folders[1].last_file, "/b/1.png");

        prefs.clear_recents();
        assert!(prefs.recent_folders().is_empty());
    }

    #[test]
    fn recent_folders_use_the_full_path_when_names_collide() {
        let mut prefs = Preferences::default();
        prefs.add_recent("/x/photos/1.png");
        prefs.add_recent("/y/photos/1.png");
        prefs.add_recent("/z/unique/1.png");

        let folders = prefs.recent_folders();
        // Most recent first: /z/unique, then the two same-named folders.
        assert_eq!(folders[0].name, "unique");
        assert_eq!(folders[1].name, "/y/photos");
        assert_eq!(folders[2].name, "/x/photos");
    }
}
