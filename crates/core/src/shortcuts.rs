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
        key: "find",
        readable: "Find File",
        defaults: &["cmd-f"],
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
        key: "crop",
        readable: "Crop",
        defaults: &["cmd-k"],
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
        // qView uses Ctrl+F here, but Find File owns that chord (⌘F / Ctrl+F).
        // Keep Flip in the mirror family (F) without a command modifier.
        defaults: &["shift-f"],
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

/// Presentation-only display group for the settings table, Picview-style
/// section headers (文件 / 查看 / 动画 / 窗口). The key set itself stays
/// exactly qView's `ShortcutManager` list; this only decides which section a
/// row renders under.
pub fn group(key: &str) -> &'static str {
    match key {
        "open"
        | "openurl"
        | "reloadfile"
        | "opencontainingfolder"
        | "showfileinfo"
        | "undo"
        | "copy"
        | "paste"
        | "rename"
        | "delete"
        | "deletepermanent"
        | "saveframeas"
        | "find" => "files",
        "firstfile" | "previousfile" | "nextfile" | "lastfile" | "randomfile" | "zoomin"
        | "zoomout" | "resetzoom" | "originalsize" | "crop" | "rotateright" | "rotateleft"
        | "mirror" | "flip" => "view",
        "pause" | "nextframe" | "decreasespeed" | "resetspeed" | "increasespeed" => "animation",
        _ => "window",
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_maps_to_a_known_display_group() {
        let known = ["files", "view", "animation", "window"];
        for def in DEFS {
            assert!(
                known.contains(&group(def.key)),
                "unknown display group for action {:?}",
                def.key
            );
        }
    }

    #[test]
    fn core_file_actions_share_the_first_group() {
        assert_eq!(group("open"), "files");
        assert_eq!(group("deletepermanent"), "files");
        assert_eq!(group("saveframeas"), "files");
        assert_eq!(group("previousfile"), "view");
        assert_eq!(group("zoomin"), "view");
        assert_eq!(group("flip"), "view");
        assert_eq!(group("pause"), "animation");
        assert_eq!(group("quit"), "window");
    }

    #[test]
    fn default_shortcuts_do_not_collide() {
        let mut seen = std::collections::BTreeMap::new();
        for def in DEFS {
            for value in def.defaults {
                if let Some(other) = seen.insert(*value, def.key) {
                    panic!("{value} is bound to both {other} and {}", def.key);
                }
            }
        }
    }
}
