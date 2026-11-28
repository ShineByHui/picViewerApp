//! Linux mount-table parsing for network-volume detection.
//!
//! A path alone cannot tell an NFS/CIFS/SSHFS mount from a local disk, and
//! `statfs` reports the same magic for several FUSE filesystems. The mount
//! table is the reliable source: match the longest mount-point prefix and
//! inspect its filesystem type.

use std::path::{Path, PathBuf};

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
}
