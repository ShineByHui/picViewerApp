//! Mount-table parsing for network-volume detection.
//!
//! A path alone cannot tell an NFS/CIFS/SSHFS mount from a local disk, and
//! `statfs` reports the same magic for several FUSE filesystems. The mount
//! table is the reliable source: match the longest mount-point prefix and
//! inspect its filesystem type. Linux reads `/proc/self/mountinfo`; macOS
//! feeds `getfsstat(MNT_NOWAIT)` entries into the same classifier.

use std::path::{Path, PathBuf};
#[cfg(any(not(any(target_os = "macos", target_os = "windows")), test))]
use std::sync::{Mutex, OnceLock};
#[cfg(any(not(any(target_os = "macos", target_os = "windows")), test))]
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// Filesystem types that live on the network (or are remote/cloud FUSE mounts
/// whose first read is as slow as a share). Includes the `f_fstypename` values
/// macOS reports for SMB/AFP/WebDAV/FUSE mounts alongside the Linux names.
const NETWORK_FILESYSTEMS: &[&str] = &[
    "9p",
    "afpfs",
    "afs",
    "ceph",
    "cifs",
    "davfs",
    "fuse.curlftpfs",
    "fuse.davfs2",
    "fuse.gvfsd-fuse",
    "fuse.rclone",
    "fuse.s3fs",
    "fuse.sshfs",
    "glusterfs",
    "lustre",
    "macfuse",
    "ncpfs",
    "nfs",
    "nfs4",
    "osxfuse",
    "smb3",
    "smbfs",
    "webdav",
];

/// How long a parsed mount table is reused before `/proc/self/mountinfo` is
/// read again. Mounts change rarely, and a stale answer only affects preload
/// budgets and the thumbnail disk cache — never what is displayed.
#[cfg(any(not(any(target_os = "macos", target_os = "windows")), test))]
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

#[cfg(any(not(any(target_os = "macos", target_os = "windows")), test))]
#[derive(Default)]
struct TableCache {
    text: Option<Arc<str>>,
    read_at: Option<Instant>,
}

#[cfg(any(not(any(target_os = "macos", target_os = "windows")), test))]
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

/// Whether a mount table's filesystem type name lives on the network. Shared
/// by the Linux mountinfo walker and the macOS `getfsstat` walker.
pub(crate) fn is_network_fs_type(fs_type: &str) -> bool {
    NETWORK_FILESYSTEMS.contains(&fs_type)
}

/// Whether `path` sits on a network mount described by `/proc/self/mountinfo`
/// contents. The longest matching mount point wins, so a local disk mounted
/// inside a network share (or the reverse) is classified correctly.
#[cfg(any(not(any(target_os = "macos", target_os = "windows")), test))]
pub(crate) fn network_mount_for(path: &Path, mountinfo: &str) -> bool {
    let mounts = mountinfo.lines().filter_map(|line| {
        let (left, right) = line.split_once(" - ")?;
        let mount_point = left.split_whitespace().nth(4)?;
        let fs_type = right.split_whitespace().next()?;
        Some((unescape(mount_point), fs_type))
    });
    mount_is_network(path, mounts)
}

/// Classify `path` against mount entries: the longest mount-point prefix wins
/// and decides the filesystem type. `mounts` yields `(mount_point, fs_type)`
/// from whichever table the platform provides.
pub(crate) fn mount_is_network<S: AsRef<str>>(
    path: &Path,
    mounts: impl IntoIterator<Item = (PathBuf, S)>,
) -> bool {
    let mut best: Option<(usize, S)> = None;
    for (mount_point, fs_type) in mounts {
        if !path.starts_with(&mount_point) {
            continue;
        }
        let length = mount_point.as_os_str().len();
        if best.as_ref().is_none_or(|(previous, _)| length > *previous) {
            best = Some((length, fs_type));
        }
    }
    best.is_some_and(|(_, fs_type)| is_network_fs_type(fs_type.as_ref()))
}

/// Absolute, lexically cleaned form of `path` for mount-point matching.
///
/// Resolves `.` and `..` without touching the filesystem: classifying a path
/// must never `stat` a share that may be asleep. Symlinks are deliberately not
/// resolved for the same reason.
pub(crate) fn normalized_absolute(path: &Path) -> Option<PathBuf> {
    use std::path::Component;

    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    let mut cleaned = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(cleaned.components().next_back(), Some(Component::Normal(_))) {
                    cleaned.pop();
                }
            }
            other => cleaned.push(other.as_os_str()),
        }
    }
    Some(cleaned)
}

/// Decode the octal escapes (`\040` for space, `\134` for backslash, …) that
/// the kernel uses for mount points containing whitespace.
#[cfg(any(not(any(target_os = "macos", target_os = "windows")), test))]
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

    #[test]
    fn network_filesystem_types_recognise_remote_mounts() {
        for name in [
            "nfs",
            "nfs4",
            "cifs",
            "smb3",
            "smbfs",
            "afpfs",
            "webdav",
            "fuse.sshfs",
            "fuse.gvfsd-fuse",
            "macfuse",
        ] {
            assert!(is_network_fs_type(name), "{name} should count as remote");
        }
        for name in ["ext4", "apfs", "tmpfs", "overlay", "ntfs"] {
            assert!(!is_network_fs_type(name), "{name} is local");
        }
    }

    #[test]
    fn mount_entries_pick_the_longest_match_and_classify_their_type() {
        let mounts = [
            (PathBuf::from("/"), "apfs"),
            (PathBuf::from("/Volumes/nas"), "smbfs"),
            (PathBuf::from("/Volumes/nas/fast"), "apfs"),
        ];
        assert!(mount_is_network(
            Path::new("/Volumes/nas/photo.jpg"),
            mounts.clone()
        ));
        // A local disk mounted inside a network share stays local.
        assert!(!mount_is_network(
            Path::new("/Volumes/nas/fast/photo.jpg"),
            mounts.clone()
        ));
        assert!(!mount_is_network(
            Path::new("/Volumes/nas2/photo.jpg"),
            mounts.clone()
        ));
        assert!(!mount_is_network(Path::new("/Users/me/photo.jpg"), mounts));
    }

    #[test]
    fn normalized_absolute_cleans_dot_segments_without_io() {
        let base = std::env::current_dir().unwrap();
        let path = base.join("a").join("b").join("..").join("c");
        assert_eq!(normalized_absolute(&path), Some(base.join("a").join("c")));
    }

    #[cfg(unix)]
    #[test]
    fn normalized_absolute_keeps_the_root_and_drops_leading_parents() {
        assert_eq!(
            normalized_absolute(Path::new("/mnt/nas/../nas/photo.jpg")),
            Some(PathBuf::from("/mnt/nas/photo.jpg"))
        );
        assert_eq!(
            normalized_absolute(Path::new("/../photo.jpg")),
            Some(PathBuf::from("/photo.jpg"))
        );
    }
}
