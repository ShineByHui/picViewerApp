//! Build script: embeds the application icon into the Windows executable.
//!
//! Cargo has no icon support of its own — the icon has to arrive as a compiled
//! resource. We locate the MSVC resource compiler (`rc.exe`), turn
//! `assets/app.rc` into a `.res` and hand it to the linker. A missing resource
//! compiler only costs the icon, never the build, so every failure path here is
//! a warning rather than an error.

use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let Some(rc) = find_rc() else {
        println!("cargo:warning=rc.exe not found; building without an icon");
        return;
    };

    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by cargo")).join("app.res");
    let script = PathBuf::from("assets").join("app.rc");
    let status = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&out)
        .arg(&script)
        .status();

    match status {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg-bins={}", out.display());
        }
        Ok(status) => {
            println!("cargo:warning=rc.exe exited with {status}; building without an icon");
        }
        Err(error) => {
            println!("cargo:warning=could not run {}: {error}", rc.display());
        }
    }
}

/// Locate `rc.exe`.
///
/// It sits in the Windows SDK and is on `PATH` only inside a developer prompt,
/// so try `PATH` first and then the newest installed SDK for the target
/// architecture. `RC` overrides both for unusual setups.
fn find_rc() -> Option<PathBuf> {
    if let Some(explicit) = env::var_os("RC") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }

    if Command::new("rc").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc"));
    }

    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => "x64",
    };
    let kits = env::var_os("ProgramFiles(x86)").or_else(|| env::var_os("ProgramFiles"))?;
    let bin = PathBuf::from(kits)
        .join("Windows Kits")
        .join("10")
        .join("bin");

    let mut versions: Vec<PathBuf> = std::fs::read_dir(bin)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    // SDK directories are named after the build number, so compare numerically
    // instead of lexicographically ("10.0.9" sorts before "10.0.10").
    versions.sort_by_key(|path| version_key(path));

    versions
        .into_iter()
        .rev()
        .map(|version| version.join(arch).join("rc.exe"))
        .find(|candidate| candidate.is_file())
}

fn version_key(path: &std::path::Path) -> Vec<u32> {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect()
}
