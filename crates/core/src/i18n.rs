//! Lightweight source-string translation table.
//!
//! qView's `.ts` catalogs are converted into JSON maps at development time and
//! embedded here. UI code calls [`t`] with the English source string; unknown
//! strings fall back to English. This keeps the viewer build self-contained
//! and makes it possible to add more catalogs without a code generator at
//! runtime.

use std::{
    collections::HashMap,
    sync::{Arc, OnceLock, RwLock},
};

static MAPS: &[(&str, &str)] = &[
    ("bg", include_str!("../assets/i18n/bg.json")),
    ("bn", include_str!("../assets/i18n/bn.json")),
    ("cs", include_str!("../assets/i18n/cs.json")),
    ("de", include_str!("../assets/i18n/de.json")),
    ("es", include_str!("../assets/i18n/es.json")),
    ("et", include_str!("../assets/i18n/et.json")),
    ("fr", include_str!("../assets/i18n/fr.json")),
    ("gl", include_str!("../assets/i18n/gl.json")),
    ("hr", include_str!("../assets/i18n/hr.json")),
    ("hu", include_str!("../assets/i18n/hu.json")),
    ("id", include_str!("../assets/i18n/id.json")),
    ("is", include_str!("../assets/i18n/is.json")),
    ("it", include_str!("../assets/i18n/it.json")),
    ("ja", include_str!("../assets/i18n/ja.json")),
    ("kmr", include_str!("../assets/i18n/kmr.json")),
    ("ko", include_str!("../assets/i18n/ko.json")),
    ("nb_NO", include_str!("../assets/i18n/nb_NO.json")),
    ("nl", include_str!("../assets/i18n/nl.json")),
    ("pl", include_str!("../assets/i18n/pl.json")),
    ("pt_BR", include_str!("../assets/i18n/pt_BR.json")),
    ("pt_PT", include_str!("../assets/i18n/pt_PT.json")),
    ("ru", include_str!("../assets/i18n/ru.json")),
    ("sv", include_str!("../assets/i18n/sv.json")),
    ("tr", include_str!("../assets/i18n/tr.json")),
    ("uk", include_str!("../assets/i18n/uk.json")),
    ("vi", include_str!("../assets/i18n/vi.json")),
    ("zh_Hans", include_str!("../assets/i18n/zh_Hans.json")),
    ("zh_Hant", include_str!("../assets/i18n/zh_Hant.json")),
];

/// One immutable translation snapshot. `init` swaps in a fresh `Arc`; readers
/// clone the `Arc` under a brief read lock, so the previous catalog is freed
/// once the last reader releases it instead of leaking on every switch.
struct Catalog {
    map: HashMap<String, Arc<str>>,
    language: String,
}

static CURRENT: OnceLock<RwLock<Option<Arc<Catalog>>>> = OnceLock::new();

fn slot() -> &'static RwLock<Option<Arc<Catalog>>> {
    CURRENT.get_or_init(|| RwLock::new(None))
}

fn catalog() -> Option<Arc<Catalog>> {
    slot().read().ok()?.clone()
}

pub fn init(language: &str) {
    let code = if language == "system" {
        system_language()
    } else {
        language.to_string()
    };
    let map = MAPS
        .iter()
        .find(|(candidate, _)| *candidate == code)
        .and_then(|(_, json)| serde_json::from_str::<HashMap<String, String>>(json).ok())
        .map(|map| {
            map.into_iter()
                .map(|(key, value)| (key, Arc::<str>::from(value)))
                .collect()
        })
        .unwrap_or_default();
    let catalog = Arc::new(Catalog {
        map,
        language: code,
    });
    // The old catalog is reclaimed when the last reader holding its `Arc`
    // releases it; switching languages no longer leaks.
    if let Ok(mut current) = slot().write() {
        *current = Some(catalog);
    }
}

pub fn language() -> String {
    catalog()
        .map(|catalog| catalog.language.clone())
        .unwrap_or_default()
}

/// Look up a translation without falling back to the source string.
///
/// Callers that need a context-specific variant (for example the Settings
/// shortcut table, which uses qView's `ShortcutManager` names rather than the
/// menu labels) can test for a namespaced key and fall back themselves.
pub fn try_t(source: &str) -> Option<Arc<str>> {
    let catalog = catalog()?;
    let map = &catalog.map;
    // Most sources have no mnemonic marker, so avoid allocating a normalized
    // key on every lookup (rendering translates labels repeatedly).
    let translated = if source.contains('&') {
        let normalized = source.replace('&', "");
        map.get(&normalized).or_else(|| map.get(source))
    } else {
        map.get(source)
    }?;
    Some(translated.clone())
}

/// Returns a cheaply-clonable `Arc<str>`; the UI converts it to a GPUI
/// `SharedString` at the call site (`SharedString: From<Arc<str>>`), keeping the
/// core free of the renderer dependency without adding per-frame allocation.
pub fn t(source: &str) -> Arc<str> {
    try_t(source).unwrap_or_else(|| Arc::from(source))
}

/// Translate a template and replace `{}` placeholders in order.
pub fn tf(source: &str, args: &[&str]) -> String {
    let mut output = t(source).to_string();
    for arg in args {
        output = output.replacen("{}", arg, 1);
    }
    output
}

pub fn system_language() -> String {
    if let Some(code) = std::env::var("LC_ALL")
        .or_else(|_| std::env::var("LANG"))
        .ok()
        .and_then(|locale| locale_to_code(&locale))
    {
        return code;
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(output) = std::process::Command::new("defaults")
            .args(["read", "-g", "AppleLanguages"])
            .output()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            let language = text
                .lines()
                .map(str::trim)
                .find(|line| line.starts_with('"'))
                .map(|line| line.trim_matches(|ch| ch == '"' || ch == ','));
            if let Some(code) = language.and_then(locale_to_code) {
                return code;
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(code) = windows_system_language() {
            return code;
        }
    }
    "en".to_string()
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetUserDefaultLocaleName(locale_name: *mut u16, cch_locale_name: i32) -> i32;
}

/// Windows GUI processes launched from Explorer have no `LANG`/`LC_ALL`, so
/// ask the user's default locale (BCP-47, for example `zh-CN`).
#[cfg(windows)]
fn windows_system_language() -> Option<String> {
    use std::os::windows::ffi::OsStringExt;

    const LOCALE_NAME_MAX_LENGTH: usize = 85;
    let mut buffer = [0u16; LOCALE_NAME_MAX_LENGTH];
    // SAFETY: `buffer` is a valid out-buffer of `LOCALE_NAME_MAX_LENGTH` UTF-16 units.
    let length = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
    if length <= 1 {
        return None;
    }
    let name = std::ffi::OsString::from_wide(&buffer[..length as usize - 1]);
    locale_to_code(&name.to_string_lossy())
}

fn locale_to_code(locale: &str) -> Option<String> {
    let locale = locale
        .split(['.', '@'])
        .next()
        .unwrap_or(locale)
        .replace('-', "_");
    if locale.is_empty() {
        return None;
    }
    let lower = locale.to_lowercase();
    if lower.starts_with("zh") {
        return Some(
            if lower.contains("tw")
                || lower.contains("hk")
                || lower.contains("mo")
                || lower.contains("hant")
            {
                "zh_Hant"
            } else {
                "zh_Hans"
            }
            .to_string(),
        );
    }
    if lower.starts_with("pt_br") {
        return Some("pt_BR".into());
    }
    if lower.starts_with("pt") {
        return Some("pt_PT".into());
    }
    if lower.starts_with("nb") || lower.starts_with("no") {
        return Some("nb_NO".into());
    }
    Some(locale.split('_').next().unwrap_or(&locale).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_catalog_translates_and_falls_back() {
        init("zh_Hans");
        assert_eq!(&*t("File"), "文件");
        assert_eq!(&*t("Open..."), "打开...");
        assert_eq!(&*t("Miscellaneous"), "其他");
        assert_eq!(&*t("shortcut/First File"), "首张图片");
        assert_eq!(try_t("a string that has no translation"), None);
        assert_eq!(
            &*t("a string that has no translation"),
            "a string that has no translation"
        );
        init("en");
        assert_eq!(&*t("File"), "File");
    }

    #[test]
    fn locale_codes_are_normalized() {
        assert_eq!(locale_to_code("zh_CN.UTF-8").as_deref(), Some("zh_Hans"));
        assert_eq!(locale_to_code("zh-TW").as_deref(), Some("zh_Hant"));
        assert_eq!(locale_to_code("de_DE.UTF-8").as_deref(), Some("de"));
        assert_eq!(locale_to_code("pt_BR").as_deref(), Some("pt_BR"));
        // Windows reports BCP-47 locale names from GetUserDefaultLocaleName.
        assert_eq!(locale_to_code("zh-CN").as_deref(), Some("zh_Hans"));
        assert_eq!(locale_to_code("zh-Hant-TW").as_deref(), Some("zh_Hant"));
        assert_eq!(locale_to_code("pt-BR").as_deref(), Some("pt_BR"));
        assert_eq!(locale_to_code("ja-JP").as_deref(), Some("ja"));
    }
}
