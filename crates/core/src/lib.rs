//! Core logic for picViewerApp: image decoding, viewport math, folder
//! navigation, settings, translations and platform services.
//!
//! This crate does not link GPUI: decoded frames are renderer-agnostic
//! `Arc<dyn frame::FrameImage>` values, and the application binds its frame
//! factory at startup (see `frame_bridge` on the app side). Windowing, menus
//! and rendering live in the `picViewerApp` crate; splitting the two keeps UI
//! edits from recompiling the decoding/platform half of the codebase.

pub mod action_scope;
pub mod animation;
pub mod consts;
pub mod culling;
pub mod errors;
pub mod exporter;
pub mod folder;
pub mod frame;
pub mod gallery;
pub mod histogram;
pub mod i18n;
pub mod image_document;
pub mod logging;
mod migration;
pub mod pixel_probe;
pub mod platform;
pub mod resample;
pub mod settings;
pub mod shortcuts;
pub mod viewport;
pub mod workflow;
