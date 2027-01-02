//! Culling review state: the controller, its three-list grouping and the
//! background copy batch description.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gpui_kit::{Keystroke, UniformListScrollHandle};

use crate::culling::{CullDecision, CullingSession};
use crate::image_document::{ColorSpaceMode, ImageOrientation};
use crate::main_window::ThumbBatch;
use crate::thumbnail_cache::{ThumbOwner, ThumbnailCache};

pub(in crate::main_window) const LIST_TILE: f32 = 40.;
pub(in crate::main_window) const LIST_ROW_HEIGHT: f32 = 46.;
pub(in crate::main_window) const LIST_CARD_HEIGHT: f32 = 42.;
pub(in crate::main_window) const LIST_OVERSCAN: usize = 2;
pub(in crate::main_window) const MAX_LIST_INFLIGHT: usize = 4;
pub(in crate::main_window) const LIST_PENDING: usize = 0;
pub(in crate::main_window) const LIST_KEEP: usize = 1;
pub(in crate::main_window) const LIST_REJECT: usize = 2;

pub(in crate::main_window) struct CullingList {
    pub(in crate::main_window) paths: Rc<Vec<PathBuf>>,
    pub(in crate::main_window) scroll: UniformListScrollHandle,
}

impl Default for CullingList {
    fn default() -> Self {
        Self {
            paths: Rc::new(Vec::new()),
            scroll: UniformListScrollHandle::new(),
        }
    }
}

#[derive(Default)]
pub(in crate::main_window) struct CullingController {
    pub(in crate::main_window) active: bool,
    pub(in crate::main_window) summary_open: bool,
    pub(in crate::main_window) session: CullingSession,
    /// Folder directory this session belongs to; leaving it ends the mode.
    pub(in crate::main_window) dir: Option<PathBuf>,
    pub(in crate::main_window) batch: Option<CullingBatch>,
    /// Thumbnail surface for the three lists (40 px tiles, shared cache).
    pub(in crate::main_window) thumbs: ThumbnailCache,
    pub(in crate::main_window) owner: ThumbOwner,
    pub(in crate::main_window) thumbs_batch: ThumbBatch,
    pub(in crate::main_window) entries: Rc<Vec<PathBuf>>,
    pub(in crate::main_window) cache_dir: Option<PathBuf>,
    pub(in crate::main_window) cache_revision: u64,
    pub(in crate::main_window) key_mode: Option<ColorSpaceMode>,
    pub(in crate::main_window) key_device: u32,
    pub(in crate::main_window) lists_revision: (u64, u64),
    pub(in crate::main_window) lists: [CullingList; 3],
    pub(in crate::main_window) visible_paths: HashSet<PathBuf>,
    pub(in crate::main_window) current: Option<PathBuf>,
    /// Rotation/orientation the current image had when it entered review
    /// (taken from the viewer at enter, reset to upright when culling moves
    /// to another image or another file replaces it outside review). Preview
    /// rotations are undone back to this state on exit so they never leak
    /// into normal browsing.
    pub(in crate::main_window) base_rotation: u16,
    pub(in crate::main_window) base_orientation: ImageOrientation,
}

impl CullingController {
    pub(in crate::main_window) fn new(thumbs: ThumbnailCache, owner: ThumbOwner) -> Self {
        Self {
            thumbs,
            owner,
            ..Self::default()
        }
    }

    /// Forget the baseline of the image currently under review; the next
    /// image (opened in or outside review) starts upright as its own baseline.
    pub(in crate::main_window) fn reset_preview_baseline(&mut self) {
        self.base_rotation = 0;
        self.base_orientation = ImageOrientation::default();
    }
}

pub(in crate::main_window) fn list_for_decision(decision: CullDecision) -> usize {
    match decision {
        CullDecision::Pending => LIST_PENDING,
        CullDecision::Keep => LIST_KEEP,
        CullDecision::Reject => LIST_REJECT,
    }
}

pub(in crate::main_window) fn list_scroll_base(
    handle: &UniformListScrollHandle,
) -> gpui_kit::ScrollHandle {
    handle.0.borrow().base_handle.clone()
}

/// Visible row window of a list from its scroll handle, with overscan. Before
/// the first layout (bounds zero) feed the first few rows so tiles are ready.
pub(in crate::main_window) fn visible_list_range(
    handle: &UniformListScrollHandle,
    len: usize,
) -> (usize, usize) {
    if len == 0 {
        return (0, 0);
    }
    let base = list_scroll_base(handle);
    let height = base.bounds().size.height.as_f32();
    let (top, bottom) = if height > 0.0 {
        let offset = (-base.offset().y.as_f32()).max(0.0);
        let top = (offset / LIST_ROW_HEIGHT).floor() as usize;
        let bottom = ((offset + height) / LIST_ROW_HEIGHT).ceil() as usize;
        (top, bottom)
    } else {
        (0, len.min(MAX_LIST_INFLIGHT * 2))
    };
    let top = top.saturating_sub(LIST_OVERSCAN).min(len);
    let bottom = (bottom + LIST_OVERSCAN).min(len);
    (top.min(bottom), bottom)
}

pub(in crate::main_window) struct CullingBatch {
    pub(in crate::main_window) total: usize,
    pub(in crate::main_window) done: usize,
    pub(in crate::main_window) failed: usize,
    pub(in crate::main_window) dest: PathBuf,
    pub(in crate::main_window) cancel: Arc<AtomicBool>,
}

pub(in crate::main_window) fn plain_key(keystroke: &Keystroke) -> bool {
    !keystroke.modifiers.platform && !keystroke.modifiers.control && !keystroke.modifiers.alt
}

/// Single-file delete shortcuts are swallowed while culling: review never
/// changes files, and a stray Delete must not bypass that.
pub(in crate::main_window) fn is_delete_key(keystroke: &Keystroke) -> bool {
    let key = keystroke.key.as_str();
    key == "delete"
        || ((keystroke.modifiers.platform || keystroke.modifiers.control) && key == "backspace")
}

/// First unused `Kept`, `Kept 2`, ... subfolder path under `parent`.
pub(in crate::main_window) fn unique_kept_dir(parent: &Path) -> PathBuf {
    let mut candidate = parent.join("Kept");
    let mut suffix = 2usize;
    while candidate.exists() {
        candidate = parent.join(format!("Kept {suffix}"));
        suffix += 1;
    }
    candidate
}
