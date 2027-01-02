//! Culling (selection review) mode.
//!
//! A session-only pass over the current folder: mark each image Keep or
//! Reject with single keys, jump to the next unmarked image, undo the last
//! change, and finally copy the kept images into a `Kept` subfolder of the
//! current directory from a summary overlay. Marks live in
//! `culling::CullingSession` (keyed by path), never touch the filesystem, and
//! are discarded when the mode ends.
//!
//! Split into `state` (controller, list grouping, batch description),
//! `actions` (lifecycle, keys, decisions), `batch` (copy execution) and
//! `render` (status bar, decision lists, summary and progress modals).

mod actions;
mod batch;
mod render;
mod state;

pub(super) use state::CullingController;

/// Width of the right-hand culling lists dock; the image view gets the rest.
pub(super) const CULLING_DOCK_WIDTH: f32 = 304.;
