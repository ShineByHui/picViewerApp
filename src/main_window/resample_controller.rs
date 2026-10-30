use super::*;

/// Display-sized texture cache, still and animated, for one window.
#[derive(Default)]
pub(super) struct ResampleController {
    /// Texture resampled to the current display size (qView's `scaleExpensively`).
    pub(super) resampled: Option<(ResampleKey, Arc<RenderImage>)>,
    /// Target size requested for the current zoom, shared by stills and frames.
    pub(super) target: Option<(u32, u32, bool)>,
    /// Frames pre-resampled in the background for the current display size.
    pub(super) animation: HashMap<ResampleKey, Arc<RenderImage>>,
    pub(super) animation_order: VecDeque<ResampleKey>,
    pub(super) animation_pending: HashSet<(ResampleKey, u64)>,
    pub(super) animation_generation: u64,
    pub(super) task: Option<Task<()>>,
    pub(super) debounce: Option<Task<()>>,
    pub(super) generation: u64,
    pub(super) last_zoom: Option<(u32, u32)>,
}
