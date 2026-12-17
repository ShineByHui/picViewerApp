//! Native file dialogs for Linux via `zenity` or `kdialog`.
//!
//! GPUI's prompt cannot filter by extension; the desktop tools give users the
//! familiar GTK/KDE picker. When neither tool is installed the caller falls
//! back to GPUI's prompt.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DialogTool {
    Zenity,
    Kdialog,
}

impl DialogTool {
    fn program(self) -> &'static str {
        match self {
            Self::Zenity => "zenity",
            Self::Kdialog => "kdialog",
        }
    }
}

fn find_command(name: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let paths = path_env?;
    std::env::split_paths(paths)
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file())
}

fn pick_tool(path_env: Option<&OsStr>) -> Option<(DialogTool, PathBuf)> {
    [DialogTool::Zenity, DialogTool::Kdialog]
        .into_iter()
        .find_map(|tool| find_command(tool.program(), path_env).map(|program| (tool, program)))
}

fn is_available_in(path_env: Option<&OsStr>) -> bool {
    pick_tool(path_env).is_some()
}

pub fn is_available() -> bool {
    is_available_in(std::env::var_os("PATH").as_deref())
}

fn globs(extensions: &[&str]) -> String {
    extensions
        .iter()
        .map(|extension| {
            // GTK/Qt filter globs are case-sensitive; classes also match .JPG.
            let pattern: String = extension
                .chars()
                .map(|character| {
                    if character.is_ascii_alphabetic() {
                        format!(
                            "[{}{}]",
                            character.to_ascii_lowercase(),
                            character.to_ascii_uppercase()
                        )
                    } else {
                        character.to_string()
                    }
                })
                .collect();
            format!("*.{pattern}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn open_files_args(
    tool: DialogTool,
    extensions: &[&str],
    multiple: bool,
    directory: Option<&Path>,
) -> Vec<String> {
    match tool {
        DialogTool::Zenity => {
            let mut args = vec!["--file-selection".to_string()];
            if multiple {
                args.push("--multiple".to_string());
                args.push("--separator=\n".to_string());
            }
            if let Some(directory) = directory {
                args.push(format!("--filename={}/", directory.display()));
            }
            args.push(format!("--file-filter=Images | {}", globs(extensions)));
            args
        }
        DialogTool::Kdialog => {
            let start = directory
                .map(|directory| directory.display().to_string())
                .unwrap_or_else(|| ".".to_string());
            let mut args = vec![
                "--getopenfilename".to_string(),
                start,
                format!("Images ({})", globs(extensions)),
            ];
            if multiple {
                args.push("--multiple".to_string());
                args.push("--separate-output".to_string());
            }
            args
        }
    }
}

fn save_file_args(
    tool: DialogTool,
    directory: &Path,
    suggested_name: &str,
    extensions: &[&str],
) -> Vec<String> {
    let initial = directory.join(suggested_name);
    match tool {
        DialogTool::Zenity => vec![
            "--file-selection".to_string(),
            "--save".to_string(),
            "--confirm-overwrite".to_string(),
            format!("--filename={}", initial.display()),
            format!("--file-filter=Images | {}", globs(extensions)),
        ],
        DialogTool::Kdialog => vec![
            "--getsavefilename".to_string(),
            initial.display().to_string(),
            format!("Images ({})", globs(extensions)),
        ],
    }
}

pub fn open_files(
    extensions: &[&str],
    multiple: bool,
    directory: Option<&Path>,
) -> Option<Vec<PathBuf>> {
    open_files_with_path(
        std::env::var_os("PATH").as_deref(),
        extensions,
        multiple,
        directory,
    )
}

fn open_files_with_path(
    path_env: Option<&OsStr>,
    extensions: &[&str],
    multiple: bool,
    directory: Option<&Path>,
) -> Option<Vec<PathBuf>> {
    let (tool, program) = pick_tool(path_env)?;
    let args = open_files_args(tool, extensions, multiple, directory);
    let output = Command::new(program).args(&args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let paths: Vec<PathBuf> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect();
    (!paths.is_empty()).then_some(paths)
}

pub fn save_file(directory: &Path, suggested_name: &str, extensions: &[&str]) -> Option<PathBuf> {
    save_file_with_path(
        std::env::var_os("PATH").as_deref(),
        directory,
        suggested_name,
        extensions,
    )
}

fn save_file_with_path(
    path_env: Option<&OsStr>,
    directory: &Path,
    suggested_name: &str,
    extensions: &[&str],
) -> Option<PathBuf> {
    let (tool, program) = pick_tool(path_env)?;
    let args = save_file_args(tool, directory, suggested_name, extensions);
    let output = Command::new(program).args(&args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let path = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempTree(PathBuf);

    impl TempTree {
        fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "picviewer-dialogs-{tag}-{}-{sequence}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn join(&self, relative: &str) -> PathBuf {
            self.0.join(relative)
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_fake_tool(dir: &Path, name: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, script).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
    }

    /// Fake tool that records every argv entry NUL-separated into `log` and
    /// then prints `stdout`.
    fn recording_script(log: &Path, stdout: &str, exit_code: u8) -> String {
        format!(
            "#!/bin/sh\nfor arg in \"$@\"; do printf '%s\\000' \"$arg\"; done > '{}'\nprintf '{}'\nexit {}\n",
            log.display(),
            stdout.replace('\n', "\\n"),
            exit_code
        )
    }

    fn logged_args(log: &Path) -> Vec<String> {
        std::fs::read(log)
            .unwrap()
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect()
    }

    #[test]
    fn image_globs_match_any_casing() {
        assert_eq!(globs(&["png", "j2k"]), "*.[pP][nN][gG] *.[jJ]2[kK]");
    }

    #[test]
    fn zenity_open_args_cover_single_multiple_and_directory() {
        assert_eq!(
            open_files_args(DialogTool::Zenity, &["png"], false, None),
            vec!["--file-selection", "--file-filter=Images | *.[pP][nN][gG]"]
        );
        assert_eq!(
            open_files_args(
                DialogTool::Zenity,
                &["png", "jpg"],
                true,
                Some(Path::new("/pics")),
            ),
            vec![
                "--file-selection",
                "--multiple",
                "--separator=\n",
                "--filename=/pics/",
                "--file-filter=Images | *.[pP][nN][gG] *.[jJ][pP][gG]",
            ]
        );
    }

    #[test]
    fn kdialog_open_args_use_start_directory_and_separate_output() {
        assert_eq!(
            open_files_args(DialogTool::Kdialog, &["png"], false, None),
            vec!["--getopenfilename", ".", "Images (*.[pP][nN][gG])",]
        );
        assert_eq!(
            open_files_args(
                DialogTool::Kdialog,
                &["png"],
                true,
                Some(Path::new("/pics")),
            ),
            vec![
                "--getopenfilename",
                "/pics",
                "Images (*.[pP][nN][gG])",
                "--multiple",
                "--separate-output",
            ]
        );
    }

    #[test]
    fn save_args_build_the_initial_file_name() {
        assert_eq!(
            save_file_args(DialogTool::Zenity, Path::new("/pics"), "shot.png", &["png"]),
            vec![
                "--file-selection",
                "--save",
                "--confirm-overwrite",
                "--filename=/pics/shot.png",
                "--file-filter=Images | *.[pP][nN][gG]",
            ]
        );
        assert_eq!(
            save_file_args(
                DialogTool::Kdialog,
                Path::new("/pics"),
                "shot.png",
                &["png"]
            ),
            vec![
                "--getsavefilename",
                "/pics/shot.png",
                "Images (*.[pP][nN][gG])",
            ]
        );
    }

    #[test]
    fn fake_zenity_is_preferred_and_its_output_is_parsed() {
        let temp = TempTree::new("zenity-open");
        let bin = temp.join("bin");
        let log = temp.join("zenity-args");
        write_fake_tool(
            &bin,
            "zenity",
            &recording_script(&log, "/tmp/one.png\\n/tmp/two.PNG\\n", 0),
        );
        let kdialog_log = temp.join("kdialog-args");
        write_fake_tool(
            &bin,
            "kdialog",
            &recording_script(&kdialog_log, "/tmp/unused.png\\n", 0),
        );

        let paths = open_files_with_path(
            Some(bin.as_os_str()),
            &["png"],
            true,
            Some(Path::new("/pics")),
        )
        .expect("fake zenity should return its two paths");
        assert_eq!(
            paths,
            vec![PathBuf::from("/tmp/one.png"), PathBuf::from("/tmp/two.PNG")]
        );
        assert_eq!(
            logged_args(&log),
            open_files_args(DialogTool::Zenity, &["png"], true, Some(Path::new("/pics")))
        );
        assert!(
            !kdialog_log.exists(),
            "zenity must win when both tools are installed"
        );
    }

    #[test]
    fn fake_kdialog_handles_save_and_reports_cancellation() {
        let temp = TempTree::new("kdialog-save");
        let bin = temp.join("bin");
        let log = temp.join("kdialog-args");
        write_fake_tool(
            &bin,
            "kdialog",
            &recording_script(&log, "/pics/shot.png\\n", 0),
        );

        let path = save_file_with_path(
            Some(bin.as_os_str()),
            Path::new("/pics"),
            "shot.png",
            &["png"],
        )
        .expect("fake kdialog should return the chosen path");
        assert_eq!(path, PathBuf::from("/pics/shot.png"));
        assert_eq!(
            logged_args(&log),
            save_file_args(
                DialogTool::Kdialog,
                Path::new("/pics"),
                "shot.png",
                &["png"]
            )
        );

        // Cancellation is a non-zero exit status, which must become `None`.
        let cancel_bin = temp.join("cancel-bin");
        write_fake_tool(
            &cancel_bin,
            "kdialog",
            &recording_script(&temp.join("cancel-args"), "", 1),
        );
        assert!(
            open_files_with_path(Some(cancel_bin.as_os_str()), &["png"], false, None).is_none()
        );
        assert!(
            save_file_with_path(
                Some(cancel_bin.as_os_str()),
                Path::new("/pics"),
                "shot.png",
                &["png"],
            )
            .is_none()
        );
    }

    #[test]
    fn missing_tools_disable_the_dialogs() {
        let temp = TempTree::new("no-tools");
        let empty = temp.join("empty-bin");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(!is_available_in(Some(empty.as_os_str())));
        assert!(!is_available_in(None));
        assert!(open_files_with_path(Some(empty.as_os_str()), &["png"], false, None).is_none());
        assert!(
            save_file_with_path(
                Some(empty.as_os_str()),
                Path::new("/pics"),
                "shot.png",
                &["png"],
            )
            .is_none()
        );
    }
}
