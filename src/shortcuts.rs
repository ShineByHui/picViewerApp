//! qView's configurable shortcut table.
//!
//! Shortcuts are stored as GPUI keystroke strings (for example `cmd-shift-o`)
//! and rendered with macOS symbols in the UI. Every action can have several
//! shortcuts, just like qView's `QStringList` based shortcut manager.

use std::collections::BTreeMap;

use crate::platform;

#[derive(Debug, Clone, Copy)]
pub struct ShortcutDef {
    pub key: &'static str,
    pub readable: &'static str,
    pub defaults: &'static [&'static str],
}

/// Ordered exactly like ShortcutManager::initializeShortcutsList() in qView.
pub const DEFS: &[ShortcutDef] = &[
    ShortcutDef {
        key: "open",
        readable: "Open",
        defaults: &["cmd-o"],
    },
    ShortcutDef {
        key: "openurl",
        readable: "Open URL",
        defaults: &["cmd-shift-o"],
    },
    ShortcutDef {
        key: "reloadfile",
        readable: "Reload File",
        defaults: &["cmd-r"],
    },
    ShortcutDef {
        key: "opencontainingfolder",
        readable: "Show in Finder",
        defaults: &[],
    },
    ShortcutDef {
        key: "showfileinfo",
        readable: "Show File Info",
        defaults: &["i"],
    },
    ShortcutDef {
        key: "undo",
        readable: "Restore from Trash",
        defaults: &["cmd-z"],
    },
    ShortcutDef {
        key: "copy",
        readable: "Copy",
        defaults: &["cmd-c"],
    },
    ShortcutDef {
        key: "paste",
        readable: "Paste",
        defaults: &["cmd-v"],
    },
    ShortcutDef {
        key: "rename",
        readable: "Rename",
        defaults: &["cmd-enter", "f2"],
    },
    ShortcutDef {
        key: "delete",
        readable: "Move to Trash",
        defaults: &["cmd-backspace", "delete"],
    },
    ShortcutDef {
        key: "deletepermanent",
        readable: "Delete Permanently",
        defaults: &["cmd-alt-backspace", "shift-delete"],
    },
    ShortcutDef {
        key: "firstfile",
        readable: "First File",
        defaults: &["home"],
    },
    ShortcutDef {
        key: "previousfile",
        readable: "Previous File",
        defaults: &["left"],
    },
    ShortcutDef {
        key: "nextfile",
        readable: "Next File",
        defaults: &["right"],
    },
    ShortcutDef {
        key: "lastfile",
        readable: "Last File",
        defaults: &["end"],
    },
    ShortcutDef {
        key: "randomfile",
        readable: "Random File",
        defaults: &["r"],
    },
    ShortcutDef {
        key: "zoomin",
        readable: "Zoom In",
        defaults: &["cmd-=", "cmd-shift-="],
    },
    ShortcutDef {
        key: "zoomout",
        readable: "Zoom Out",
        defaults: &["cmd--"],
    },
    ShortcutDef {
        key: "resetzoom",
        readable: "Reset Zoom",
        defaults: &["cmd-0"],
    },
    ShortcutDef {
        key: "originalsize",
        readable: "Original Size",
        defaults: &["o"],
    },
    ShortcutDef {
        key: "rotateright",
        readable: "Rotate Right",
        defaults: &["up"],
    },
    ShortcutDef {
        key: "rotateleft",
        readable: "Rotate Left",
        defaults: &["down"],
    },
    ShortcutDef {
        key: "mirror",
        readable: "Mirror",
        defaults: &["f"],
    },
    ShortcutDef {
        key: "flip",
        readable: "Flip",
        defaults: &["cmd-f"],
    },
    ShortcutDef {
        key: "saveframeas",
        readable: "Save Frame As",
        defaults: &["cmd-s"],
    },
    ShortcutDef {
        key: "pause",
        readable: "Pause",
        defaults: &["p"],
    },
    ShortcutDef {
        key: "nextframe",
        readable: "Next Frame",
        defaults: &["n"],
    },
    ShortcutDef {
        key: "decreasespeed",
        readable: "Decrease Speed",
        defaults: &["["],
    },
    ShortcutDef {
        key: "resetspeed",
        readable: "Reset Speed",
        defaults: &["\\"],
    },
    ShortcutDef {
        key: "increasespeed",
        readable: "Increase Speed",
        defaults: &["]"],
    },
    ShortcutDef {
        key: "slideshow",
        readable: "Toggle Slideshow",
        defaults: &[],
    },
    ShortcutDef {
        key: "options",
        readable: "Settings",
        defaults: &["cmd-,"],
    },
    ShortcutDef {
        key: "newwindow",
        readable: "New Window",
        defaults: &["cmd-n"],
    },
    ShortcutDef {
        key: "closewindow",
        readable: "Close Window",
        defaults: &["cmd-w"],
    },
    ShortcutDef {
        key: "closeallwindows",
        readable: "Close All",
        defaults: &["cmd-alt-w"],
    },
    ShortcutDef {
        key: "quit",
        readable: "Quit",
        defaults: &["cmd-q"],
    },
];

pub fn default_map() -> BTreeMap<String, Vec<String>> {
    DEFS.iter()
        .map(|def| {
            (
                def.key.to_string(),
                def.defaults
                    .iter()
                    .map(|value| platform::current().default_shortcut(value))
                    .collect(),
            )
        })
        .collect()
}

pub fn defaults_for(key: &str) -> Vec<String> {
    DEFS.iter()
        .find(|def| def.key == key)
        .map(|def| {
            def.defaults
                .iter()
                .map(|value| platform::current().default_shortcut(value))
                .collect()
        })
        .unwrap_or_default()
}

pub fn display_name(def: &ShortcutDef) -> String {
    let platform = platform::current();
    let source = match def.key {
        "opencontainingfolder" => platform.show_in_file_manager_label(),
        "undo" => platform.restore_label().to_string(),
        "delete" => platform.move_to_trash_label().to_string(),
        _ => def.readable.to_string(),
    };
    // qView's Settings → Shortcuts table uses `ShortcutManager`'s readable
    // names, which differ from the menu labels for a few actions (for example
    // "First File" is 首张图片 there but 首文件 in the Go menu). Catalogs can
    // provide a `shortcut/` variant; otherwise fall back to the menu string.
    crate::i18n::try_t(&format!("shortcut/{source}"))
        .map(|name| name.to_string())
        .unwrap_or_else(|| crate::i18n::t(&source).to_string())
}

pub fn readable_name(key: &str) -> String {
    DEFS.iter()
        .find(|def| def.key == key)
        .map(display_name)
        .unwrap_or_else(|| "Unknown".to_string())
}

/// Render one stored keystroke (`cmd-shift-o`) with macOS symbols.
pub fn readable_shortcut(value: &str) -> String {
    if value.trim().is_empty() {
        return String::new();
    }
    let platform = platform::current();
    match gpui_kit::Keystroke::parse(value) {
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

pub fn readable_shortcuts(values: &[String]) -> String {
    values
        .iter()
        .filter(|value| !value.is_empty())
        .map(|value| readable_shortcut(value))
        .collect::<Vec<_>>()
        .join(", ")
}

/// True when the keystroke only consists of modifiers and should not be stored
/// as a shortcut on its own.
pub fn is_modifier_only(keystroke: &gpui_kit::Keystroke) -> bool {
    matches!(
        keystroke.key.as_str(),
        "shift" | "control" | "alt" | "platform" | "function"
    )
}

/// Turn a captured GPUI keystroke back into the storage syntax.
pub fn shortcut_string(keystroke: &gpui_kit::Keystroke) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "macos")]
    fn formatting_matches_qt() {
        assert_eq!(readable_shortcut("cmd-shift-o"), "⇧⌘O");
        assert_eq!(readable_shortcut("cmd-alt-backspace"), "⌥⌘⌫");
        assert_eq!(readable_shortcut("cmd-enter"), "⌘↩");
        assert_eq!(readable_shortcut("f2"), "F2");
        assert_eq!(readable_shortcut("left"), "←");
        assert_eq!(readable_shortcut("cmd-,"), "⌘,");
        assert_eq!(readable_shortcut("["), "[");
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn formatting_matches_qt_text() {
        assert_eq!(readable_shortcut("ctrl-shift-o"), "Ctrl+Shift+O");
        assert_eq!(
            readable_shortcut("ctrl-alt-backspace"),
            "Ctrl+Alt+Backspace"
        );
        assert_eq!(readable_shortcut("ctrl-enter"), "Ctrl+Enter");
        assert_eq!(readable_shortcut("f2"), "F2");
        assert_eq!(readable_shortcut("left"), "Left");
        assert_eq!(readable_shortcut("["), "[");
    }

    #[test]
    fn all_defaults_parse() {
        for values in default_map().values() {
            for value in values {
                assert!(
                    gpui_kit::Keystroke::parse(value).is_ok(),
                    "default shortcut {value} should parse"
                );
            }
        }
    }
}
