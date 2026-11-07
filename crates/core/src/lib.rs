//! Core logic for picViewerApp: image decoding, viewport math, folder
//! navigation, settings, translations and platform services.
//!
//! This crate links `gpui-kit` only for shared data types (`RenderImage`,
//! `Size`, `Keystroke`, `SharedString`); windowing, menus and rendering live in
//! the `picViewerApp` crate. Splitting the two keeps UI edits from recompiling
//! the decoding/platform half of the codebase.

pub mod animation;
pub mod consts;
pub mod errors;
pub mod exporter;
pub mod folder;
pub mod frame;
pub mod i18n;
pub mod image_document;
pub mod logging;
mod migration;
pub mod platform;
pub mod resample;
pub mod settings;
pub mod shortcuts;
pub mod viewport;