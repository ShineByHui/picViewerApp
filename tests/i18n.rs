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
const ALLOWED_UNTRANSLATED: &[&str] = &[
    "Could not read the current image.",
    "Could not save image: {}",
    "Unsupported image format.",
    "a string that has no translation",
];

const NEEDLES: &[&str] = &[
    "t(\"",
    "tf(\"",
    "menu_action(\"",
    "menu(\"",
    "MenuEntry::action(\"",
    "MenuEntry::submenu(\"",
    "MenuItem::action(\"",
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

/// Find literals following `needle` (which must end with the opening quote).
fn scan(text: &str, needle: &str, out: &mut BTreeSet<String>) {
    let mut offset = 0;
    while let Some(relative) = text[offset..].find(needle) {
        let at = offset + relative;
        let before = text[..at].chars().next_back();
        if before.is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'))
            && let Some(value) = parse_literal(&text[at + needle.len()..])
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
        "t(\"",
        &mut found,
    );
    assert!(found.contains("Hello"));
    assert!(found.contains("Open..."));
    assert!(!found.contains("Skip me"));
}

#[test]
fn ui_strings_have_simplified_chinese_translations() {
    let catalog: HashMap<String, String> =
        serde_json::from_str(include_str!("../assets/i18n/zh_Hans.json"))
            .expect("zh_Hans.json must parse");

    let mut files = Vec::new();
    rs_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );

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
