//! Guards the three places the workspace version lives: `[workspace.package]`
//! in the root `Cargo.toml`, plus the `picViewerApp` and `picviewer-core`
//! entries in `Cargo.lock`.
//!
//! The version is bumped by hand on every commit. A missed lock entry does not
//! fail a normal build, but it leaves the package metadata inconsistent and
//! only surfaces later as a `--locked` error with a misleading message.

use std::{fs, path::Path};

#[test]
fn cargo_lock_matches_the_workspace_version() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let manifest = fs::read_to_string(root.join("Cargo.toml")).expect("read Cargo.toml");
    let lock = fs::read_to_string(root.join("Cargo.lock")).expect("read Cargo.lock");

    let version = workspace_version(&manifest);
    for package in ["picViewerApp", "picviewer-core"] {
        let locked = locked_version(&lock, package);
        assert_eq!(
            locked, version,
            "{package} is {locked} in Cargo.lock but the workspace is {version}; \
             bump both lock entries when incrementing the version"
        );
    }
}

/// `version = "x.y.z"` inside `[workspace.package]`.
fn workspace_version(manifest: &str) -> String {
    let (_, section) = manifest
        .split_once("[workspace.package]")
        .expect("Cargo.toml has a [workspace.package] section");
    section
        .lines()
        .find_map(|line| line.trim().strip_prefix("version = "))
        .map(|value| value.trim().trim_matches('"').to_string())
        .expect("[workspace.package] has no version")
}

/// The `version` line that follows `name = "<package>"` in `Cargo.lock`.
fn locked_version(lock: &str, package: &str) -> String {
    let marker = format!("name = \"{package}\"");
    let (_, entry) = lock
        .split_once(&marker)
        .unwrap_or_else(|| panic!("{package} is missing from Cargo.lock"));
    entry
        .lines()
        .find_map(|line| line.trim().strip_prefix("version = "))
        .map(|value| value.trim().trim_matches('"').to_string())
        .unwrap_or_else(|| panic!("{package} has no version in Cargo.lock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_version_reads_the_package_section() {
        let manifest = "[package]\nversion = \"9.9.9\"\n\n[workspace.package]\nversion = \"1.2.3\"\nedition = \"2024\"\n";
        assert_eq!(workspace_version(manifest), "1.2.3");
    }

    #[test]
    fn locked_version_reads_the_matching_package() {
        let lock = "[[package]]\nname = \"other\"\nversion = \"0.1.0\"\n\n\
                    [[package]]\nname = \"picviewer-core\"\nversion = \"7.1.144\"\n";
        assert_eq!(locked_version(lock, "picviewer-core"), "7.1.144");
    }
}
