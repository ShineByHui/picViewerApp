//! Linux mount-table parsing for network-volume detection.
//!
//! A path alone cannot tell an NFS/CIFS/SSHFS mount from a local disk, and
//! `statfs` reports the same magic for several FUSE filesystems. The mount
//! table is the reliable source: match the longest mount-point prefix and
//! inspect its filesystem type.

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use std::sync::{Mutex, OnceLock};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// Filesystem types that live on the network. FUSE-based remote/cloud mounts
/// are included because their first read is as slow as a share.
const NETWORK_FILESYSTEMS: &[&str] = &[
    "9p",
    "afs",
    "ceph",
    "cifs",
    "davfs",
    "fuse.davfs2",
    "fuse.rclone",
    "fuse.sshfs",
    "glusterfs",
    "lustre",
    "nfs",
    "nfs4",
    "smb3",
    "smbfs",
];

/// How long a parsed mount table is reused before `/proc/self/mountinfo` is
/// read again. Mounts change rarely, and a stale answer only affects preload
/// budgets and the thumbnail disk cache — never what is displayed.
const REFRESH_AFTER: Duration = Duration::from_secs(10);

/// Contents of `/proc/self/mountinfo`, reused across calls.
///
/// Slideshow ticks and folder scans ask for this once per file; each read is a
/// syscall plus a full parse of the table. The short TTL still notices a share
/// mounted while the viewer is running.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn mount_table() -> Option<Arc<str>> {
    static CACHE: OnceLock<Mutex<TableCache>> = OnceLock::new();
    let mut cache = CACHE
        .get_or_init(|| Mutex::new(TableCache::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.get(Instant::now(), || {
        std::fs::read_to_string("/proc/self/mountinfo").ok()
    })
}

#[derive(Default)]
struct TableCache {
    text: Option<Arc<str>>,
    read_at: Option<Instant>,
}

impl TableCache {
    fn get(&mut self, now: Instant, read: impl FnOnce() -> Option<String>) -> Option<Arc<str>> {
        if let (Some(text), Some(read_at)) = (&self.text, self.read_at)
            && now.saturating_duration_since(read_at) < REFRESH_AFTER
        {
            return Some(Arc::clone(text));
        }
        match read() {
            Some(text) => {
                let text: Arc<str> = text.into();
                self.text = Some(Arc::clone(&text));
                self.read_at = Some(now);
                Some(text)
            }
            // Keep the last good table: a transient read failure must not turn
            // a network mount into a local one.
            None => self.text.clone(),
        }
    }
}

/// Whether `path` sits on a network mount described by `/proc/self/mountinfo`
/// contents. The longest matching mount point wins, so a local disk mounted
/// inside a network share (or the reverse) is classified correctly.
pub(crate) fn network_mount_for(path: &Path, mountinfo: &str) -> bool {
    let mut best: Option<(usize, &str)> = None;
    for line in mountinfo.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let Some(mount_point) = left.split_whitespace().nth(4) else {
            continue;
        };
        let Some(fs_type) = right.split_whitespace().next() else {
            continue;
        };
        let mount_point = unescape(mount_point);
        if !path.starts_with(&mount_point) {
            continue;
        }
        let length = mount_point.as_os_str().len();
        if best.is_none_or(|(previous, _)| length > previous) {
            best = Some((length, fs_type));
        }
    }
    best.is_some_and(|(_, fs_type)| NETWORK_FILESYSTEMS.contains(&fs_type))
}

/// Decode the octal escapes (`\040` for space, `\134` for backslash, …) that
/// the kernel uses for mount points containing whitespace.
fn unescape(field: &str) -> PathBuf {
    let bytes = field.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\'
            && index + 3 < bytes.len()
            && bytes[index + 1..index + 4]
                .iter()
                .all(|byte| (b'0'..=b'7').contains(byte))
        {
            let value = (bytes[index + 1] - b'0') * 64
                + (bytes[index + 2] - b'0') * 8
                + (bytes[index + 3] - b'0');
            decoded.push(value);
            index += 4;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    PathBuf::from(String::from_utf8_lossy(&decoded).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = concat!(
        "36 35 98:0 / / rw,noatime - ext4 /dev/sda1 rw\n",
        "40 35 0:40 / /mnt/nas rw,relatime - nfs4 server:/export rw\n",
        "41 35 0:41 / /mnt/share rw - 9p host rw\n",
        "42 35 0:42 / /home/u/ssh rw - fuse.sshfs sshfs rw\n",
        "43 35 0:43 / /mnt/my\\040share rw - cifs //server/share rw\n",
    );

    #[test]
    fn network_mounts_are_detected_by_filesystem_type() {
        assert!(network_mount_for(Path::new("/mnt/nas/photo.jpg"), TABLE));
        assert!(network_mount_for(Path::new("/mnt/share/photo.jpg"), TABLE));
        assert!(network_mount_for(Path::new("/home/u/ssh/photo.jpg"), TABLE));
        assert!(network_mount_for(Path::new("/mnt/my share/a.jpg"), TABLE));
        assert!(!network_mount_for(Path::new("/home/u/photo.jpg"), TABLE));
    }

    #[test]
    fn the_longest_mount_point_wins() {
        let table = concat!(
            "36 35 98:0 / / rw - ext4 /dev/sda1 rw\n",
            "40 35 0:40 / /mnt/nas rw - nfs4 server:/export rw\n",
            "44 35 0:44 / /mnt/nas/fast rw - ext4 /dev/sdb1 rw\n",
        );
        // A local disk mounted inside a network share stays local.
        assert!(!network_mount_for(Path::new("/mnt/nas/fast/a.jpg"), table));
        assert!(network_mount_for(Path::new("/mnt/nas/other/a.jpg"), table));
    }

    #[test]
    fn component_boundaries_do_not_match_a_sibling_prefix() {
        let table = "40 35 0:40 / /mnt/nas rw - nfs4 s:/e rw\n";
        assert!(!network_mount_for(Path::new("/mnt/nas2/a.jpg"), table));
    }

    #[test]
    fn the_mount_table_is_reused_until_the_refresh_window_expires() {
        let mut cache = TableCache::default();
        let start = Instant::now();
        assert_eq!(
            cache.get(start, || Some("first".to_string())).as_deref(),
            Some("first")
        );

        // Inside the window the reader is not called at all.
        let reused = cache.get(start + Duration::from_secs(1), || {
            panic!("the mount table must not be re-read inside the window")
        });
        assert_eq!(reused.as_deref(), Some("first"));

        let refreshed = cache.get(start + REFRESH_AFTER, || Some("second".to_string()));
        assert_eq!(refreshed.as_deref(), Some("second"));
    }

    #[test]
    fn a_failed_read_keeps_the_previous_mount_table() {
        let mut cache = TableCache::default();
        let start = Instant::now();
        assert_eq!(
            cache.get(start, || Some("table".to_string())).as_deref(),
            Some("table")
        );
        assert_eq!(
            cache.get(start + REFRESH_AFTER, || None).as_deref(),
            Some("table")
        );
    }
}
