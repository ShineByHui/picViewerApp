//! Guards English UI source strings against missing Simplified Chinese
//! translations.
//!
//! `i18n::t` silently falls back to the source string, so a typo in a catalog
//! key only shows up as an untranslated label at runtime. This test scans the
//! source for the common literal patterns and checks the default catalog.

use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
};

/// Strings that are intentionally left in English (technical diagnostics and
/// the fixture used by the i18n fallback test).
const ALLOWED_UNTRANSLATED: &[&str] = &["a string that has no translation"];

const NEEDLES: &[&str] = &[
    "t(",
    "tf(",
    "menu_action(",
    "menu(",
    "MenuEntry::action(",
    "MenuEntry::submenu(",
    "MenuItem::action(",
];

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rs_files(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
}

/// Parse a Rust string literal starting just after its opening quote.
fn parse_literal(text: &str) -> Option<String> {
    let mut chars = text.chars();
    let mut value = String::new();
    loop {
        match chars.next()? {
            '"' => return Some(value),
            '\\' => match chars.next()? {
                'n' => value.push('\n'),
                't' => value.push('\t'),
                'r' => value.push('\r'),
                '\\' => value.push('\\'),
                '"' => value.push('"'),
                '0' => value.push('\0'),
                'u' => {
                    if chars.next()? != '{' {
                        return None;
                    }
                    let mut hex = String::new();
                    loop {
                        let ch = chars.next()?;
                        if ch == '}' {
                            break;
                        }
                        hex.push(ch);
                    }
                    value.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                _ => return None,
            },
            ch => value.push(ch),
        }
    }
}

/// Find literals following `needle` (which ends with the opening parenthesis).
///
/// The literal is not always on the same line: UI code wraps long strings after
/// `t(`, and those calls used to escape this guard entirely. Skip whitespace
/// before requiring the opening quote so wrapped literals are scanned too.
fn scan(text: &str, needle: &str, out: &mut BTreeSet<String>) {
    let mut offset = 0;
    while let Some(relative) = text[offset..].find(needle) {
        let at = offset + relative;
        let before = text[..at].chars().next_back();
        let rest = text[at + needle.len()..].trim_start();
        if before.is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'))
            && let Some(literal) = rest.strip_prefix('"')
            && let Some(value) = parse_literal(literal)
        {
            out.insert(value);
        }
        offset = at + needle.len();
    }
}

#[test]
fn scanner_skips_identifiers_that_end_in_t() {
    let mut found = BTreeSet::new();
    scan(
        r#"t("Hello"); crate::i18n::t("Open..."); try_t("Skip me");"#,
        "t(",
        &mut found,
    );
    assert!(found.contains("Hello"));
    assert!(found.contains("Open..."));
    assert!(!found.contains("Skip me"));
}

#[test]
fn scanner_reads_literals_wrapped_onto_the_next_line() {
    let mut found = BTreeSet::new();
    scan(
        "alert(cx, crate::i18n::t(\n    \"Open...\",\n).to_string());",
        "t(",
        &mut found,
    );
    assert!(found.contains("Open..."));
}

/// Catalogues kept in sync with the source strings. Adding a UI string means
/// updating all of them in the same change; the other qView catalogues are
/// partial by design (upstream never finished them) and are left alone.
const FULLY_TRANSLATED: &[&str] = &[
    "zh_Hans", "zh_Hant", "de", "fr", "ja", "es", "ru", "pt_BR", "it", "ko",
];

fn read_catalog(manifest: &Path, code: &str) -> HashMap<String, String> {
    let path = manifest.join(format!("crates/core/assets/i18n/{code}.json"));
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{} must parse: {error}", path.display()))
}

#[test]
fn fully_translated_catalogues_cover_the_source_catalogue() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let reference = read_catalog(manifest, "zh_Hans");
    for code in FULLY_TRANSLATED {
        let catalog = read_catalog(manifest, code);
        let mut missing: Vec<&str> = reference
            .keys()
            .filter(|key| !catalog.contains_key(*key))
            .map(String::as_str)
            .collect();
        missing.sort_unstable();
        assert!(
            missing.is_empty(),
            "{code}.json is missing {} strings: {missing:#?}",
            missing.len()
        );
    }
}

/// The ten maintained catalogues mirror the source catalogue exactly: every
/// string it has, and nothing else.
///
/// The "nothing else" half matters: a renamed UI string leaves the old key
/// behind in the other catalogues unless someone cleans every file by hand.
/// `Location:` was renamed to `Folder:` on 2026-11-07 and survived in 24
/// catalogues because only the coverage half was checked here.
#[test]
fn fully_translated_catalogues_carry_no_extra_strings() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let reference = read_catalog(manifest, "zh_Hans");
    for code in FULLY_TRANSLATED {
        let catalog = read_catalog(manifest, code);
        let mut extra: Vec<&str> = catalog
            .keys()
            .filter(|key| !reference.contains_key(*key))
            .map(String::as_str)
            .collect();
        extra.sort_unstable();
        assert!(
            extra.is_empty(),
            "{code}.json carries {} strings the source catalogue does not have \
             (renamed or removed UI strings): {extra:#?}",
            extra.len()
        );
    }
}

#[test]
fn every_offered_language_has_a_non_empty_catalogue() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (code, label) in picviewer_core::settings::LANGUAGES {
        if matches!(*code, "system" | "en") {
            continue;
        }
        let catalog = read_catalog(manifest, code);
        assert!(
            !catalog.is_empty(),
            "{label} is offered in Settings but {code}.json is empty"
        );
    }
}
#[test]
fn ui_strings_have_simplified_chinese_translations() {
    let catalog: HashMap<String, String> =
        serde_json::from_str(include_str!("../crates/core/assets/i18n/zh_Hans.json"))
            .expect("zh_Hans.json must parse");

    let mut files = Vec::new();
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    rs_files(&manifest.join("src"), &mut files);
    rs_files(&manifest.join("crates/core/src"), &mut files);

    let mut missing = BTreeSet::new();
    for file in files {
        let text = fs::read_to_string(&file).expect("source file");
        let mut literals = BTreeSet::new();
        for needle in NEEDLES {
            scan(&text, needle, &mut literals);
        }
        for literal in literals {
            if ALLOWED_UNTRANSLATED.contains(&literal.as_str()) {
                continue;
            }
            let normalized = literal.replace('&', "");
            if !catalog.contains_key(&literal) && !catalog.contains_key(&normalized) {
                missing.insert(literal);
            }
        }
    }

    assert!(
        missing.is_empty(),
        "missing zh_Hans translations for: {missing:#?}"
    );
}
