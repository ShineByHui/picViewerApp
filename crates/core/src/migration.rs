//! One-shot import of qView's macOS preferences.
//!
//! Only runs when this app has no config file yet. Settings, recents and
//! shortcut overrides are imported; Qt key sequences are translated into GPUI
//! keystrokes on a best-effort basis.

use std::collections::HashMap;

use crate::settings::{Preferences, RecentFile};

/// The user-defaults suite qView stored its settings in. Only the macOS reader
/// below can open it, so the name is compiled out everywhere else.
#[cfg(target_os = "macos")]
const QVIEW_SUITE: &str = "com.qview.qView";

/// Every `options.*` key we know how to import.
#[cfg(target_os = "macos")]
const OPTION_KEYS: &[&str] = &[
    "bgcolorenabled",
    "bgcolor",
    "titlebarmode",
    "windowresizemode",
    "minwindowresizedpercentage",
    "maxwindowresizedpercentage",
    "hidetitlebar",
    "forcedarkmode",
    "quitonlastwindow",
    "menubarenabled",
    "fullscreendetails",
    "ctrldragwindow",
    "filteringenabled",
    "scalingenabled",
    "scalingtwoenabled",
    "scalefactor",
    "scrollzoom",
    "fractionalzoom",
    "cursorzoom",
    "cropmode",
    "pastactualsizeenabled",
    "colorspaceconversion",
    "language",
    "sortmode",
    "sortdescending",
    "preloadingmode",
    "loopfoldersenabled",
    "slideshowreversed",
    "slideshowtimer",
    "afterdelete",
    "askdelete",
    "allowmimecontentdetection",
    "saverecents",
    "skiphidden",
];

/// A qView preference value.
///
/// Values are only ever constructed by the macOS reader and the tests; the
/// mapping in [`apply_values`] reads them on every platform. Without the
/// attribute the constructors look unused on Windows and Linux.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone)]
enum Value {
    Number {
        boolean: bool,
        integer: i64,
        real: f64,
    },
    Text(String),
    List(Vec<Value>),
}

impl Value {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn number(boolean: bool, integer: i64, real: f64) -> Self {
        Self::Number {
            boolean,
            integer,
            real,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Number { boolean, .. } => Some(*boolean),
            _ => None,
        }
    }

    fn as_int(&self) -> Option<i32> {
        match self {
            Self::Number { integer, .. } => i32::try_from(*integer).ok(),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number { real, .. } => Some(*real),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }
}

/// Import `qView`'s settings/recents into `prefs`. Returns true when anything
/// was applied.
pub fn import_into(prefs: &mut Preferences) -> bool {
    let Some(values) = read_qview_defaults() else {
        return false;
    };
    apply_values(prefs, &values)
}

/// Translate a Qt key sequence (`Meta+Ctrl+F`, `Del`, `Ctrl+=`) into GPUI's
/// keystroke syntax (`cmd-ctrl-f`, `delete`, `ctrl-=`).
fn qt_shortcut_to_gpui(sequence: &str) -> Option<String> {
    let mut modifiers: Vec<&'static str> = Vec::new();
    let mut key: Option<String> = None;
    for token in sequence.trim().split('+') {
        let token = token.trim().to_ascii_lowercase();
        if token.is_empty() {
            return None;
        }
        let modifier = match token.as_str() {
            "meta" | "cmd" | "command" => Some("cmd"),
            "ctrl" | "control" => Some("ctrl"),
            "alt" | "option" | "opt" => Some("alt"),
            "shift" => Some("shift"),
            _ => None,
        };
        if let Some(modifier) = modifier {
            if !modifiers.contains(&modifier) {
                modifiers.push(modifier);
            }
            continue;
        }
        if key.is_some() {
            // Multi-key sequences are not supported by GPUI bindings.
            return None;
        }
        key = Some(map_qt_key(&token)?);
    }
    let mut out = String::new();
    for modifier in modifiers {
        out.push_str(modifier);
        out.push('-');
    }
    out.push_str(&key?);
    Some(out)
}

fn map_qt_key(token: &str) -> Option<String> {
    let name = match token {
        "del" | "delete" => "delete",
        "backspace" | "back" => "backspace",
        "return" | "enter" => "enter",
        "esc" | "escape" => "escape",
        "space" => "space",
        "tab" => "tab",
        "home" => "home",
        "end" => "end",
        "left" => "left",
        "right" => "right",
        "up" => "up",
        "down" => "down",
        "pageup" | "prior" => "pageup",
        "pagedown" | "next" => "pagedown",
        "insert" | "ins" => "insert",
        "menu" | "apps" => "menu",
        "print" => "print",
        "pause" => "pause",
        "capslock" => "capslock",
        _ => {
            if token.chars().count() == 1 && token.chars().all(|c| c.is_ascii_graphic()) {
                return Some(token.to_string());
            }
            if let Some(digits) = token.strip_prefix('f')
                && !digits.is_empty()
                && digits.len() <= 2
                && digits.chars().all(|c| c.is_ascii_digit())
            {
                return Some(token.to_string());
            }
            return None;
        }
    };
    Some(name.to_string())
}

fn apply_values(prefs: &mut Preferences, values: &HashMap<String, Value>) -> bool {
    let mut changed = false;
    // A migrated user has used qView before: don't show the welcome dialog.
    if !values.is_empty() {
        prefs.first_launch = true;
    }

    macro_rules! set_bool {
        ($key:literal, $field:ident) => {
            if let Some(value) = values
                .get(concat!("options.", $key))
                .and_then(Value::as_bool)
            {
                prefs.options.$field = value;
                changed = true;
            }
        };
    }
    macro_rules! set_int {
        ($key:literal, $field:ident) => {
            if let Some(value) = values
                .get(concat!("options.", $key))
                .and_then(Value::as_int)
            {
                prefs.options.$field = value;
                changed = true;
            }
        };
    }
    macro_rules! set_real {
        ($key:literal, $field:ident) => {
            if let Some(value) = values
                .get(concat!("options.", $key))
                .and_then(Value::as_f64)
            {
                prefs.options.$field = value;
                changed = true;
            }
        };
    }
    macro_rules! set_text {
        ($key:literal, $field:ident) => {
            if let Some(value) = values
                .get(concat!("options.", $key))
                .and_then(Value::as_str)
            {
                prefs.options.$field = value.to_string();
                changed = true;
            }
        };
    }

    set_bool!("bgcolorenabled", bg_color_enabled);
    set_text!("bgcolor", bg_color);
    set_int!("titlebarmode", titlebar_mode);
    set_int!("windowresizemode", window_resize_mode);
    set_int!("minwindowresizedpercentage", min_window_resized_percentage);
    set_int!("maxwindowresizedpercentage", max_window_resized_percentage);
    set_bool!("hidetitlebar", hide_titlebar);
    // qView 6.x called this `titlebaralwaysdark`.
    if let Some(value) = values
        .get("options.forcedarkmode")
        .or_else(|| values.get("options.titlebaralwaysdark"))
        .and_then(Value::as_bool)
    {
        prefs.options.force_dark_mode = value;
        changed = true;
    }
    set_bool!("quitonlastwindow", quit_on_last_window);
    set_bool!("menubarenabled", menu_bar_enabled);
    set_bool!("fullscreendetails", fullscreen_details);
    set_bool!("ctrldragwindow", ctrl_drag_window);

    set_bool!("filteringenabled", filtering_enabled);
    set_bool!("scalingenabled", scaling_enabled);
    set_bool!("scalingtwoenabled", scaling_two_enabled);
    set_int!("scalefactor", scale_factor);
    set_int!("scrollzoom", scroll_zoom);
    set_bool!("fractionalzoom", fractional_zoom);
    set_bool!("cursorzoom", cursor_zoom);
    set_int!("cropmode", crop_mode);
    set_bool!("pastactualsizeenabled", past_actual_size_enabled);
    set_int!("colorspaceconversion", color_space_conversion);

    set_text!("language", language);
    set_int!("sortmode", sort_mode);
    set_bool!("sortdescending", sort_descending);
    set_int!("preloadingmode", preloading_mode);
    set_bool!("loopfoldersenabled", loop_folders_enabled);
    set_bool!("slideshowreversed", slideshow_reversed);
    set_real!("slideshowtimer", slideshow_timer);
    set_int!("afterdelete", after_delete);
    set_bool!("askdelete", ask_delete);
    set_bool!("allowmimecontentdetection", allow_mime_content_detection);
    set_bool!("saverecents", save_recents);
    set_bool!("skiphidden", skip_hidden);

    let mut shortcut_overrides = std::collections::BTreeMap::new();
    for def in crate::shortcuts::DEFS {
        let key = format!("shortcuts.{}", def.key);
        if let Some(Value::List(items)) = values.get(&key) {
            let converted: Vec<String> = items
                .iter()
                .filter_map(Value::as_str)
                .filter_map(qt_shortcut_to_gpui)
                .collect();
            if !converted.is_empty() {
                shortcut_overrides.insert(def.key.to_string(), converted);
            }
        }
    }
    if !shortcut_overrides.is_empty() {
        prefs.shortcuts.extend(shortcut_overrides);
        changed = true;
    }

    if let Some(Value::List(items)) = values.get("recents.recentFiles") {
        let mut recents = Vec::new();
        for item in items {
            if let Value::List(parts) = item
                && parts.len() >= 2
                && let (Some(name), Some(path)) = (parts[0].as_str(), parts[1].as_str())
                && !path.is_empty()
            {
                recents.push(RecentFile {
                    name: name.to_string(),
                    path: path.to_string(),
                });
            }
        }
        if !recents.is_empty() {
            prefs.recents = recents;
            // qView only keeps a per-file history; derive the per-folder list
            // the guide page reads from it.
            prefs.seed_folder_recents();
            changed = true;
        }
    }
    if let Some(dir) = values
        .get("recents.lastFileDialogDir")
        .and_then(Value::as_str)
    {
        prefs.last_file_dialog_dir = Some(dir.to_string());
        changed = true;
    }
    changed
}

#[cfg(target_os = "macos")]
fn read_qview_defaults() -> Option<HashMap<String, Value>> {
    use objc2::{AnyThread, rc::autoreleasepool, runtime::AnyObject};
    use objc2_foundation::{NSArray, NSNumber, NSString, NSUserDefaults};

    let suite = NSString::from_str(QVIEW_SUITE);
    autoreleasepool(|_pool| {
        let defaults = NSUserDefaults::initWithSuiteName(NSUserDefaults::alloc(), Some(&suite))?;
        let mut values = HashMap::new();

        for key in OPTION_KEYS {
            let full = format!("options.{key}");
            let Some(object) = defaults.objectForKey(&NSString::from_str(&full)) else {
                continue;
            };
            if let Some(number) = object.downcast_ref::<NSNumber>() {
                values.insert(
                    full,
                    Value::number(
                        number.boolValue(),
                        number.integerValue() as i64,
                        number.doubleValue(),
                    ),
                );
            } else if let Some(text) = object.downcast_ref::<NSString>() {
                values.insert(full, Value::Text(text.to_string()));
            }
        }

        if let Some(number) = defaults
            .objectForKey(&NSString::from_str("firstlaunch"))
            .and_then(|object| {
                object
                    .downcast_ref::<NSNumber>()
                    .map(|number| number.boolValue())
            })
        {
            values.insert("firstlaunch".to_string(), Value::number(number, 0, 0.0));
        }

        if let Some(directory) =
            defaults.stringForKey(&NSString::from_str("recents.lastFileDialogDir"))
        {
            values.insert(
                "recents.lastFileDialogDir".to_string(),
                Value::Text(directory.to_string()),
            );
        }

        for def in crate::shortcuts::DEFS {
            let key = format!("shortcuts.{}", def.key);
            let Some(array) = defaults.arrayForKey(&NSString::from_str(&key)) else {
                continue;
            };
            let mut items = Vec::new();
            for item in array.iter() {
                if let Some(text) = item.downcast_ref::<NSString>() {
                    items.push(Value::Text(text.to_string()));
                }
            }
            if !items.is_empty() {
                values.insert(key, Value::List(items));
            }
        }

        if let Some(array) = defaults.arrayForKey(&NSString::from_str("recents.recentFiles")) {
            let mut items = Vec::new();
            for item in array.iter() {
                let Some(pair) = item.downcast_ref::<NSArray<AnyObject>>() else {
                    continue;
                };
                let mut parts = Vec::new();
                for part in pair.iter() {
                    if let Some(text) = part.downcast_ref::<NSString>() {
                        parts.push(Value::Text(text.to_string()));
                    }
                }
                items.push(Value::List(parts));
            }
            values.insert("recents.recentFiles".to_string(), Value::List(items));
        }

        (!values.is_empty()).then_some(values)
    })
}

#[cfg(not(target_os = "macos"))]
fn read_qview_defaults() -> Option<HashMap<String, Value>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_options_and_recents() {
        let mut prefs = Preferences::default();
        let mut values = HashMap::new();
        values.insert(
            "options.bgcolorenabled".to_string(),
            Value::number(false, 0, 0.0),
        );
        values.insert(
            "options.bgcolor".to_string(),
            Value::Text("#101010".to_string()),
        );
        values.insert(
            "options.scalefactor".to_string(),
            Value::number(false, 40, 40.0),
        );
        values.insert(
            "options.language".to_string(),
            Value::Text("de".to_string()),
        );
        values.insert(
            "options.titlebaralwaysdark".to_string(),
            Value::number(false, 0, 0.0),
        );
        values.insert(
            "recents.recentFiles".to_string(),
            Value::List(vec![Value::List(vec![
                Value::Text("a.png".to_string()),
                Value::Text("/tmp/a.png".to_string()),
            ])]),
        );
        values.insert(
            "recents.lastFileDialogDir".to_string(),
            Value::Text("/tmp".to_string()),
        );

        assert!(apply_values(&mut prefs, &values));
        assert!(!prefs.options.bg_color_enabled);
        assert_eq!(prefs.options.bg_color, "#101010");
        assert_eq!(prefs.options.scale_factor, 40);
        assert_eq!(prefs.options.language, "de");
        assert!(!prefs.options.force_dark_mode, "legacy key is a fallback");
        assert_eq!(prefs.recents.len(), 1);
        assert_eq!(prefs.recents[0].path, "/tmp/a.png");
        assert_eq!(prefs.last_file_dialog_dir.as_deref(), Some("/tmp"));
        assert!(prefs.first_launch, "migrated users skip the welcome dialog");
    }

    #[test]
    #[ignore = "reads the real qView defaults from this Mac"]
    fn reads_qview_defaults_from_nsuserdefaults() {
        let values = read_qview_defaults().expect("qView defaults should be readable");
        assert!(values.contains_key("options.bgcolor"));
        let mut prefs = Preferences::default();
        assert!(apply_values(&mut prefs, &values));
        assert!(prefs.options.bg_color.starts_with('#'));
        println!(
            "imported language={} sort={} recents={} shortcuts={}",
            prefs.options.language,
            prefs.options.sort_mode,
            prefs.recents.len(),
            prefs.shortcuts.len()
        );
    }

    #[test]
    fn converts_qt_shortcuts() {
        assert_eq!(
            qt_shortcut_to_gpui("Meta+Ctrl+F").as_deref(),
            Some("cmd-ctrl-f")
        );
        assert_eq!(qt_shortcut_to_gpui("Del").as_deref(), Some("delete"));
        assert_eq!(qt_shortcut_to_gpui("Ctrl+=").as_deref(), Some("ctrl-="));
        assert_eq!(
            qt_shortcut_to_gpui("Shift+left").as_deref(),
            Some("shift-left")
        );
        assert_eq!(qt_shortcut_to_gpui("F2").as_deref(), Some("f2"));
        assert_eq!(qt_shortcut_to_gpui("Hyper+X"), None);
        assert_eq!(qt_shortcut_to_gpui("A+B+C"), None);
    }

    #[test]
    fn imports_shortcut_overrides() {
        let mut prefs = Preferences::default();
        let mut values = HashMap::new();
        values.insert(
            "shortcuts.nextfile".to_string(),
            Value::List(vec![Value::Text("n".to_string())]),
        );
        assert!(apply_values(&mut prefs, &values));
        assert_eq!(
            prefs.shortcuts.get("nextfile"),
            Some(&vec!["n".to_string()])
        );
    }

    #[test]
    fn empty_values_change_nothing() {
        let mut prefs = Preferences::default();
        let before = prefs.options.clone();
        assert!(!apply_values(&mut prefs, &HashMap::new()));
        assert_eq!(prefs.options, before);
    }
}
