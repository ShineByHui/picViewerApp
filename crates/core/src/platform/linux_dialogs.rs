//! Native file dialogs for Linux via `zenity` or `kdialog`.
//!
//! GPUI's prompt cannot filter by extension; the desktop tools give users the
//! familiar GTK/KDE picker. When neither tool is installed the caller falls
//! back to GPUI's prompt.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

fn has_command(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|directory| directory.join(name).is_file())
    })
}

pub fn is_available() -> bool {
    has_command("zenity") || has_command("kdialog")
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

pub fn open_files(
    extensions: &[&str],
    multiple: bool,
    directory: Option<&Path>,
) -> Option<Vec<PathBuf>> {
    let (program, args) = if has_command("zenity") {
        let mut args = vec!["--file-selection".to_string()];
        if multiple {
            args.push("--multiple".to_string());
            args.push("--separator=\n".to_string());
        }
        if let Some(directory) = directory {
            args.push(format!("--filename={}/", directory.display()));
        }
        args.push(format!("--file-filter=Images | {}", globs(extensions)));
        ("zenity", args)
    } else if has_command("kdialog") {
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
        ("kdialog", args)
    } else {
        return None;
    };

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
    let initial = directory.join(suggested_name);
    let (program, args) = if has_command("zenity") {
        (
            "zenity",
            vec![
                "--file-selection".to_string(),
                "--save".to_string(),
                "--confirm-overwrite".to_string(),
                format!("--filename={}", initial.display()),
                format!("--file-filter=Images | {}", globs(extensions)),
            ],
        )
    } else if has_command("kdialog") {
        (
            "kdialog",
            vec![
                "--getsavefilename".to_string(),
                initial.display().to_string(),
                format!("Images ({})", globs(extensions)),
            ],
        )
    } else {
        return None;
    };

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

    #[test]
    fn image_globs_match_any_casing() {
        assert_eq!(globs(&["png", "j2k"]), "*.[pP][nN][gG] *.[jJ]2[kK]");
    }
}
