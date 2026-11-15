//! UI-facing translation helpers.
//!
//! The core lookup (`picviewer_core::i18n`) returns a cheaply-clonable
//! `Arc<str>` so the core stays free of GPUI. These wrappers hand the UI a
//! `SharedString` (GPUI's element-ready string) at the boundary; the conversion
//! is the same SmolStr logic the core used before, so there is no extra
//! per-frame allocation.

use gpui_kit::SharedString;

pub use picviewer_core::i18n::{init, language, system_language, tf};

pub fn t(source: &str) -> SharedString {
    SharedString::from(picviewer_core::i18n::t(source))
}

pub fn try_t(source: &str) -> Option<SharedString> {
    picviewer_core::i18n::try_t(source).map(SharedString::from)
}
