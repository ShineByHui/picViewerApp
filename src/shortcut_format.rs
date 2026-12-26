//! GPUI keystroke formatting and capture helpers.
//!
//! The shortcut table and readable action names live in `picviewer-core`
//! (`crate::shortcuts`); these utilities need GPUI's `Keystroke` type, so they
//! sit in the UI crate to keep the core free of the renderer dependency.

use gpui_kit::{Keystroke, OperatingSystem};

use crate::platform;

/// Render one stored keystroke (`cmd-shift-o`) with macOS symbols.
pub fn readable_shortcut(value: &str, os: OperatingSystem) -> String {
    if value.trim().is_empty() {
        return String::new();
    }
    let platform = platform::current();
    match Keystroke::parse_with_os(value, os) {
        Ok(keystroke) => {
            let mut out = String::new();
            if platform.uses_shortcut_symbols() {
                if keystroke.modifiers.control {
                    out.push('⌃');
                }
                if keystroke.modifiers.alt {
                    out.push('⌥');
                }
                if keystroke.modifiers.shift {
                    out.push('⇧');
                }
                if keystroke.modifiers.platform {
                    out.push('⌘');
                }
                if keystroke.modifiers.function {
                    out.push_str("fn ");
                }
                out.push_str(&readable_key(&keystroke.key));
            } else {
                if keystroke.modifiers.control {
                    out.push_str("Ctrl+");
                }
                if keystroke.modifiers.alt {
                    out.push_str("Alt+");
                }
                if keystroke.modifiers.shift {
                    out.push_str("Shift+");
                }
                if keystroke.modifiers.platform {
                    out.push_str(platform.primary_modifier_label());
                    out.push('+');
                }
                if keystroke.modifiers.function {
                    out.push_str("Fn+");
                }
                out.push_str(&readable_key_text(&keystroke.key));
            }
            out
        }
        Err(_) => value.to_string(),
    }
}

fn readable_key(key: &str) -> String {
    match key {
        "enter" | "return" => "↩".into(),
        "backspace" => "⌫".into(),
        "delete" => "⌦".into(),
        "tab" => "⇥".into(),
        "escape" => "⎋".into(),
        "space" => "Space".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "home" => "↖".into(),
        "end" => "↘".into(),
        "pageup" => "⇞".into(),
        "pagedown" => "⇟".into(),
        "plus" => "+".into(),
        other if other.len() == 1 => other.to_uppercase(),
        other => {
            let mut chars = other.chars();
            if let Some(first) = chars.next() {
                format!("{}{}", first.to_uppercase(), chars.as_str().to_uppercase())
            } else {
                String::new()
            }
        }
    }
}

fn readable_key_text(key: &str) -> String {
    match key {
        "enter" | "return" => "Enter".into(),
        "backspace" => "Backspace".into(),
        "delete" => "Delete".into(),
        "tab" => "Tab".into(),
        "escape" => "Esc".into(),
        "space" => "Space".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        "up" => "Up".into(),
        "down" => "Down".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        "plus" => "+".into(),
        other if other.len() == 1 => other.to_uppercase(),
        other => {
            let mut chars = other.chars();
            if let Some(first) = chars.next() {
                format!("{}{}", first.to_uppercase(), chars.as_str().to_uppercase())
            } else {
                String::new()
            }
        }
    }
}

pub fn readable_shortcuts(values: &[String], os: OperatingSystem) -> String {
    values
        .iter()
        .filter(|value| !value.is_empty())
        .map(|value| readable_shortcut(value, os))
        .collect::<Vec<_>>()
        .join(", ")
}

/// True when the keystroke only consists of modifiers and should not be stored
/// as a shortcut on its own.
pub fn is_modifier_only(keystroke: &Keystroke) -> bool {
    matches!(
        keystroke.key.as_str(),
        "shift" | "control" | "alt" | "platform" | "function"
    )
}

/// Turn a captured GPUI keystroke back into the storage syntax.
pub fn shortcut_string(keystroke: &Keystroke) -> String {
    let mut parts = Vec::new();
    if keystroke.modifiers.control {
        parts.push("ctrl".to_string());
    }
    if keystroke.modifiers.alt {
        parts.push("alt".to_string());
    }
    if keystroke.modifiers.shift {
        parts.push("shift".to_string());
    }
    if keystroke.modifiers.platform {
        parts.push("cmd".to_string());
    }
    if keystroke.modifiers.function {
        parts.push("fn".to_string());
    }
    parts.push(keystroke.key.clone());
    parts.join("-")
}

/// Whether two stored shortcuts represent the same chord.
///
/// Recorded shortcuts use the canonical modifier order (`shift-cmd-o`), while
/// shipped defaults keep qView's spelling (`cmd-shift-o`). GPUI parses both
/// into the same modifiers, so comparing raw strings misses conflicts.
pub fn shortcuts_match(a: &str, b: &str, os: OperatingSystem) -> bool {
    match (
        Keystroke::parse_with_os(a, os),
        Keystroke::parse_with_os(b, os),
    ) {
        (Ok(a), Ok(b)) => shortcut_string(&a) == shortcut_string(&b),
        _ => a.trim() == b.trim(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::default_map;

    #[test]
    #[cfg(target_os = "macos")]
    fn formatting_matches_qt() {
        let os = OperatingSystem::Mac;
        assert_eq!(readable_shortcut("cmd-shift-o", os), "⇧⌘O");
        assert_eq!(readable_shortcut("cmd-alt-backspace", os), "⌥⌘⌫");
        assert_eq!(readable_shortcut("cmd-enter", os), "⌘↩");
        assert_eq!(readable_shortcut("f2", os), "F2");
        assert_eq!(readable_shortcut("left", os), "←");
        assert_eq!(readable_shortcut("cmd-,", os), "⌘,");
        assert_eq!(readable_shortcut("[", os), "[");
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn formatting_matches_qt_text() {
        let os = OperatingSystem::Windows;
        assert_eq!(readable_shortcut("ctrl-shift-o", os), "Ctrl+Shift+O");
        assert_eq!(
            readable_shortcut("ctrl-alt-backspace", os),
            "Ctrl+Alt+Backspace"
        );
        assert_eq!(readable_shortcut("ctrl-enter", os), "Ctrl+Enter");
        assert_eq!(readable_shortcut("f2", os), "F2");
        assert_eq!(readable_shortcut("left", os), "Left");
        assert_eq!(readable_shortcut("[", os), "[");
    }

    #[test]
    fn all_defaults_parse() {
        let os = match std::env::consts::OS {
            "macos" => OperatingSystem::Mac,
            "windows" => OperatingSystem::Windows,
            _ => OperatingSystem::Linux,
        };
        for values in default_map().values() {
            for value in values {
                assert!(
                    Keystroke::parse_with_os(value, os).is_ok(),
                    "default shortcut {value} should parse"
                );
            }
        }
    }

    #[test]
    fn shortcut_matching_ignores_modifier_order() {
        for (os, a, b, different) in [
            (
                OperatingSystem::Mac,
                "cmd-shift-o",
                "shift-cmd-o",
                "cmd-alt-o",
            ),
            (
                OperatingSystem::Windows,
                "ctrl-shift-o",
                "shift-ctrl-o",
                "ctrl-alt-o",
            ),
        ] {
            assert!(shortcuts_match(a, b, os), "{a} and {b} are the same chord");
            assert!(!shortcuts_match(a, different, os));
        }
    }
}
