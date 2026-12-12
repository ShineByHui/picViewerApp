//! Lazily decoded animation frames.
//!
//! Long or high-resolution animations are kept as compressed bytes plus a small
//! window of decoded frames. A dedicated worker thread owns the (not `Send`)
//! `image` frame iterator and decodes sequentially on request; the UI only ever
//! touches `Arc<dyn FrameImage>`s in the shared window, so switching frames
//! stays a pointer clone.

use std::{
    collections::BTreeMap,
    io::Cursor,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};

use crate::frame::{self, FrameImage};
use image::{
    AnimationDecoder, Frame, ImageFormat, RgbaImage,
    codecs::{gif::GifDecoder, webp::WebPDecoder},
};

use crate::errors::ImageError;
use crate::image_document::{ApngFrames, CropArea, ImageTransform};

/// Decoded frames kept around the playhead. Small enough to bound memory,
/// large enough that a look-ahead decode hides the worker latency.
pub const WINDOW: usize = 6;
/// How far ahead of the playhead to decode.
pub const LOOKAHEAD: usize = 3;
/// Decode threads exit after this long without requests; the next request
/// starts a fresh one. Keeps idle documents from parking threads forever.
const WORKER_IDLE: Duration = Duration::from_secs(30);
/// Animations whose decoded frames fit under this stay fully decoded (the fast
/// path); larger ones are decoded on demand.
pub const DEFAULT_LAZY_THRESHOLD: u64 = 128 * 1024 * 1024;

/// Builds the per-frame post-processing closure inside the worker thread, so
/// each worker owns one ICC chain instead of rebuilding its tables per frame.
pub type FrameProcessorFactory = Arc<dyn Fn() -> Box<dyn FnMut(Frame) -> Frame> + Send + Sync>;

/// Every decoded frame, either fully materialised or lazily produced.
#[derive(Clone)]
pub enum FrameStore {
    All(Vec<Arc<dyn FrameImage>>),
    Lazy(Arc<LazyAnimation>),
}

impl FrameStore {
    pub fn frame(&self, index: usize) -> Option<Arc<dyn FrameImage>> {
        match self {
            Self::All(frames) => frames.get(index).cloned(),
            Self::Lazy(lazy) => lazy.frame(index),
        }
    }

    pub fn first(&self) -> Option<Arc<dyn FrameImage>> {
        match self {
            Self::All(frames) => frames.first().cloned(),
            Self::Lazy(lazy) => lazy.frame(0),
        }
    }

    pub fn prefetch(&self, index: usize) {
        if let Self::Lazy(lazy) = self {
            lazy.request(index + LOOKAHEAD);
        }
    }

    pub fn is_ready(&self, index: usize) -> bool {
        match self {
            Self::All(frames) => index < frames.len(),
            Self::Lazy(lazy) => lazy.is_ready(index),
        }
    }

    /// Blocking lookup used by Save Frame As / Copy, which need one exact frame.
    pub fn frame_blocking(&self, index: usize) -> Option<Arc<dyn FrameImage>> {
        match self {
            Self::All(frames) => frames.get(index).cloned(),
            Self::Lazy(lazy) => lazy.ensure(index),
        }
    }

    pub fn memory_estimate(&self) -> u64 {
        match self {
            Self::All(frames) => frames.iter().map(render_bytes).sum(),
            Self::Lazy(lazy) => lazy.memory_estimate(),
        }
    }

    /// Every texture this store currently owns, for releasing sprite-atlas
    /// entries when the document is replaced.
    pub fn images(&self) -> Vec<Arc<dyn FrameImage>> {
        match self {
            Self::All(frames) => frames.clone(),
            Self::Lazy(lazy) => lazy.images(),
        }
    }

    /// Frames evicted by a lazy decoder since the last call.
    pub fn take_evicted(&self) -> Vec<Arc<dyn FrameImage>> {
        match self {
            Self::All(_) => Vec::new(),
            Self::Lazy(lazy) => lazy.take_evicted(),
        }
    }

    pub fn transformed(&self, transform: ImageTransform) -> Option<FrameStore> {
        match self {
            Self::All(frames) => {
                let mut out = Vec::with_capacity(frames.len());
                for frame in frames {
                    out.push(transform_frame(frame, transform)?);
                }
                Some(Self::All(out))
            }
            Self::Lazy(lazy) => Some(Self::Lazy(lazy.transformed(transform))),
        }
    }

    /// Crop every resident frame to `area` (in decoded frame pixels).
    pub fn cropped(&self, area: CropArea) -> Option<FrameStore> {
        let Self::All(frames) = self else {
            // Lazy animations only keep a window of frames; cropping would need
            // a new decoder that understands the crop.
            return None;
        };
        let mut out = Vec::with_capacity(frames.len());
        for frame in frames {
            let rgba = render_to_rgba(frame)?;
            let (width, height) = rgba.dimensions();
            let x = area.x.min(width.saturating_sub(1));
            let y = area.y.min(height.saturating_sub(1));
            let width = area.width.min(width - x).max(1);
            let height = area.height.min(height - y).max(1);
            let cropped = image::imageops::crop_imm(&rgba, x, y, width, height).to_image();
            out.push(rgba_to_render(cropped));
        }
        Some(Self::All(out))
    }
}

/// Orientation accumulated by successive rotate/mirror/flip commands.
///
/// Stored as `rotate(rotation) after mirror(mirrored)`; `then` composes a new
/// operation on the right, matching the eager path's "apply to the current
/// pixels" order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Orientation {
    pub rotation: u16,
    pub mirrored: bool,
}

impl Orientation {
    pub fn then(self, transform: ImageTransform) -> Self {
        match transform {
            ImageTransform::Rotate90 => Self {
                rotation: (self.rotation + 90) % 360,
                ..self
            },
            ImageTransform::Rotate180 => Self {
                rotation: (self.rotation + 180) % 360,
                ..self
            },
            ImageTransform::Rotate270 => Self {
                rotation: (self.rotation + 270) % 360,
                ..self
            },
            // mirror after rotate: H R(r) = R(-r) H
            ImageTransform::Mirror => Self {
                rotation: (360 - self.rotation) % 360,
                mirrored: !self.mirrored,
            },
            // flip is H composed with a half turn: V R(r) = R(180 - r) H
            ImageTransform::Flip => Self {
                rotation: (180 + 360 - self.rotation) % 360,
                mirrored: !self.mirrored,
            },
        }
    }

    pub fn apply(self, image: RgbaImage) -> RgbaImage {
        let image = if self.mirrored {
            image::imageops::flip_horizontal(&image)
        } else {
            image
        };
        match self.rotation % 360 {
            90 => image::imageops::rotate90(&image),
            180 => image::imageops::rotate180(&image),
            270 => image::imageops::rotate270(&image),
            _ => image,
        }
    }
}

#[cfg(test)]
fn apply_single(image: RgbaImage, transform: ImageTransform) -> RgbaImage {
    match transform {
        ImageTransform::Rotate90 => image::imageops::rotate90(&image),
        ImageTransform::Rotate180 => image::imageops::rotate180(&image),
        ImageTransform::Rotate270 => image::imageops::rotate270(&image),
        ImageTransform::Mirror => image::imageops::flip_horizontal(&image),
        ImageTransform::Flip => image::imageops::flip_vertical(&image),
    }
}

/// Transform one BGRA frame without the RGBA round-trip used by the image
/// crate helpers: the display pipeline stores BGRA, and swapping channels
/// before and after the transform doubled the memory traffic on every rotate.
fn transform_frame(
    frame: &Arc<dyn FrameImage>,
    transform: ImageTransform,
) -> Option<Arc<dyn FrameImage>> {
    let (width, height) = frame.size();
    let (width, height) = (width as usize, height as usize);
    if width == 0 || height == 0 {
        return None;
    }
    let source = frame.bgra();
    if source.len() != width * height * 4 {
        return None;
    }
    let (out_width, out_height, bytes) = transform_bgra(source, width, height, transform);
    let image = RgbaImage::from_raw(out_width as u32, out_height as u32, bytes)?;
    Some(frame::wrap(Frame::new(image)))
}

fn transform_bgra(
    source: &[u8],
    width: usize,
    height: usize,
    transform: ImageTransform,
) -> (usize, usize, Vec<u8>) {
    let mut out = vec![0u8; source.len()];
    match transform {
        ImageTransform::Rotate90 => {
            let (out_width, out_height) = (height, width);
            for y in 0..height {
                for x in 0..width {
                    copy_pixel(source, &mut out, width, out_width, x, y, height - 1 - y, x);
                }
            }
            (out_width, out_height, out)
        }
        ImageTransform::Rotate270 => {
            let (out_width, out_height) = (height, width);
            for y in 0..height {
                for x in 0..width {
                    copy_pixel(source, &mut out, width, out_width, x, y, y, width - 1 - x);
                }
            }
            (out_width, out_height, out)
        }
        ImageTransform::Rotate180 => {
            let stride = width * 4;
            for y in 0..height {
                let src_row = &source[y * stride..(y + 1) * stride];
                let dst_start = (height - 1 - y) * stride;
                let dst_row = &mut out[dst_start..dst_start + stride];
                for x in 0..width {
                    let from = x * 4;
                    let to = (width - 1 - x) * 4;
                    dst_row[to..to + 4].copy_from_slice(&src_row[from..from + 4]);
                }
            }
            (width, height, out)
        }
        ImageTransform::Mirror => {
            let stride = width * 4;
            for y in 0..height {
                let src_row = &source[y * stride..(y + 1) * stride];
                let dst_row = &mut out[y * stride..(y + 1) * stride];
                for x in 0..width {
                    let from = x * 4;
                    let to = (width - 1 - x) * 4;
                    dst_row[to..to + 4].copy_from_slice(&src_row[from..from + 4]);
                }
            }
            (width, height, out)
        }
        ImageTransform::Flip => {
            let stride = width * 4;
            for y in 0..height {
                let from = y * stride;
                let to = (height - 1 - y) * stride;
                out[to..to + stride].copy_from_slice(&source[from..from + stride]);
            }
            (width, height, out)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn copy_pixel(
    source: &[u8],
    out: &mut [u8],
    src_width: usize,
    out_width: usize,
    x: usize,
    y: usize,
    out_x: usize,
    out_y: usize,
) {
    let from = (y * src_width + x) * 4;
    let to = (out_y * out_width + out_x) * 4;
    out[to..to + 4].copy_from_slice(&source[from..from + 4]);
}

fn swap_to_bgra(buffer: &mut RgbaImage) {
    for pixel in buffer.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

fn render_bytes(frame: &Arc<dyn FrameImage>) -> u64 {
    let (width, height) = frame.size();
    (width as u64)
        .saturating_mul(height as u64)
        .saturating_mul(4)
}

fn render_to_rgba(frame: &Arc<dyn FrameImage>) -> Option<RgbaImage> {
    let (width, height) = frame.size();
    let mut bytes = frame.bgra().to_vec();
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    RgbaImage::from_raw(width, height, bytes)
}

fn rgba_to_render(mut rgba: RgbaImage) -> Arc<dyn FrameImage> {
    swap_to_bgra(&mut rgba);
    frame::wrap(Frame::new(rgba))
}

/// Decoded frames around the playhead, keyed by frame index.
struct FrameWindow {
    frames: BTreeMap<usize, Arc<dyn FrameImage>>,
    capacity: usize,
    /// Frames evicted by the decoder worker. The UI drains these to release
    /// their sprite-atlas entries; dropping the `Arc` alone would leave the
    /// GPU textures resident.
    evicted: Vec<Arc<dyn FrameImage>>,
}

impl FrameWindow {
    fn new(capacity: usize) -> Self {
        Self {
            frames: BTreeMap::new(),
            capacity,
            evicted: Vec::new(),
        }
    }

    fn get(&self, index: usize) -> Option<Arc<dyn FrameImage>> {
        self.frames.get(&index).cloned()
    }

    fn insert(&mut self, index: usize, frame: Arc<dyn FrameImage>) {
        self.frames.insert(index, frame);
        // Evict by distance from the newest frame, not by key order: after a
        // backwards seek the freshly decoded low indices must stay resident.
        while self.frames.len() > self.capacity {
            let farthest = self
                .frames
                .keys()
                .max_by_key(|&&key| key.abs_diff(index))
                .copied();
            let Some(farthest) = farthest else {
                break;
            };
            if let Some(frame) = self.frames.remove(&farthest) {
                self.evicted.push(frame);
            }
        }
    }

    fn nearest(&self, index: usize) -> Option<Arc<dyn FrameImage>> {
        // Prefer a decoded frame at or before the playhead; when the playhead
        // wrapped to 0, fall back to the tail (the previous loop's last frame)
        // instead of jumping forward to the next one.
        self.frames
            .range(..=index)
            .next_back()
            .or_else(|| self.frames.iter().next_back())
            .map(|(_, frame)| frame.clone())
    }

    fn entries(&self) -> Vec<(usize, Arc<dyn FrameImage>)> {
        self.frames.iter().map(|(i, f)| (*i, f.clone())).collect()
    }

    fn bytes(&self) -> u64 {
        self.frames.values().map(render_bytes).sum()
    }

    fn images(&self) -> Vec<Arc<dyn FrameImage>> {
        self.frames
            .values()
            .chain(self.evicted.iter())
            .cloned()
            .collect()
    }

    fn take_evicted(&mut self) -> Vec<Arc<dyn FrameImage>> {
        std::mem::take(&mut self.evicted)
    }
}

struct Request {
    target: usize,
    done: Option<Sender<()>>,
}

pub struct LazyAnimation {
    bytes: Arc<[u8]>,
    format: ImageFormat,
    processor: FrameProcessorFactory,
    orientation: Orientation,
    window: Arc<Mutex<FrameWindow>>,
    sender: Mutex<Option<Sender<Request>>>,
    /// Last target handed to the worker. Rendering and playback poll the same
    /// frame repeatedly, so identical requests are dropped before they can
    /// queue up behind a slow decode.
    last_request: Mutex<Option<usize>>,
    /// False once the worker thread exited (normally or by panicking).
    alive: Arc<AtomicBool>,
    frame_count: u32,
}

impl LazyAnimation {
    /// `seed` holds the first decoded frames (BGRA, already colour-converted) so
    /// the first render has something to show before the worker catches up.
    pub fn new(
        bytes: Arc<[u8]>,
        format: ImageFormat,
        processor: FrameProcessorFactory,
        frame_count: u32,
        seed: Vec<Frame>,
    ) -> Arc<Self> {
        let mut window = FrameWindow::new(WINDOW);
        for (index, frame) in seed.into_iter().take(WINDOW).enumerate() {
            window.insert(index, frame::wrap(frame));
        }
        Arc::new(Self {
            bytes,
            format,
            processor,
            orientation: Orientation::default(),
            window: Arc::new(Mutex::new(window)),
            sender: Mutex::new(None),
            last_request: Mutex::new(None),
            alive: Arc::new(AtomicBool::new(false)),
            frame_count,
        })
    }

    pub fn frame_count(&self) -> u32 {
        self.frame_count
    }

    /// Current frame, or the closest decoded one while the worker catches up.
    pub fn frame(&self, index: usize) -> Option<Arc<dyn FrameImage>> {
        if let Some(frame) = self.window.lock().ok().and_then(|w| w.get(index)) {
            return Some(frame);
        }
        self.request(index + LOOKAHEAD);
        self.window.lock().ok().and_then(|w| w.nearest(index))
    }

    pub fn is_ready(&self, index: usize) -> bool {
        self.window
            .lock()
            .map(|window| window.get(index).is_some())
            .unwrap_or(false)
    }

    /// Resident frames plus any that were evicted but not released yet.
    pub(crate) fn images(&self) -> Vec<Arc<dyn FrameImage>> {
        self.window
            .lock()
            .map(|window| window.images())
            .unwrap_or_default()
    }

    /// Frames the worker evicted since the last call. The window releases
    /// their sprite-atlas entries on its next render.
    pub(crate) fn take_evicted(&self) -> Vec<Arc<dyn FrameImage>> {
        self.window
            .lock()
            .map(|mut window| window.take_evicted())
            .unwrap_or_default()
    }

    pub fn request(&self, target: usize) {
        if !self.mark_request(target) {
            return;
        }
        if !self.send(Request { target, done: None }) {
            self.clear_request(target);
        }
    }

    /// Returns false when the worker is alive and already working towards
    /// `target`. A dead worker always gets a fresh request so it can restart.
    fn mark_request(&self, target: usize) -> bool {
        let mut guard = match self.last_request.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if self.alive.load(Ordering::SeqCst) && *guard == Some(target) {
            return false;
        }
        *guard = Some(target);
        true
    }

    fn clear_request(&self, target: usize) {
        let mut guard = match self.last_request.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if *guard == Some(target) {
            *guard = None;
        }
    }

    /// Block until `index` is decoded; used by Save Frame As / Copy.
    pub fn ensure(&self, index: usize) -> Option<Arc<dyn FrameImage>> {
        if let Some(frame) = self.window.lock().ok().and_then(|w| w.get(index)) {
            return Some(frame);
        }
        let (done_tx, done_rx) = mpsc::channel();
        if !self.send(Request {
            target: index + LOOKAHEAD,
            done: Some(done_tx),
        }) {
            return None;
        }
        // Poll in slices so a dead worker is noticed promptly instead of
        // blocking the caller for the full timeout.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match done_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    if !self.alive.load(Ordering::SeqCst) || Instant::now() >= deadline {
                        break;
                    }
                }
            }
        }
        self.window.lock().ok().and_then(|w| w.get(index))
    }

    pub fn memory_estimate(&self) -> u64 {
        self.bytes.len() as u64 + self.window.lock().map(|window| window.bytes()).unwrap_or(0)
    }

    /// Apply a transform to the window (so the current frame is available
    /// immediately) and to all future frames.
    pub fn transformed(&self, transform: ImageTransform) -> Arc<Self> {
        let mut window = FrameWindow::new(WINDOW);
        if let Ok(current) = self.window.lock() {
            for (index, frame) in current.entries() {
                if let Some(frame) = transform_frame(&frame, transform) {
                    window.insert(index, frame);
                }
            }
        }
        Arc::new(Self {
            bytes: self.bytes.clone(),
            format: self.format,
            processor: self.processor.clone(),
            orientation: self.orientation.then(transform),
            window: Arc::new(Mutex::new(window)),
            sender: Mutex::new(None),
            last_request: Mutex::new(None),
            alive: Arc::new(AtomicBool::new(false)),
            frame_count: self.frame_count,
        })
    }

    fn sender(&self) -> Sender<Request> {
        let mut guard = match self.sender.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(sender) = guard.as_ref() {
            if self.alive.load(Ordering::SeqCst) {
                return sender.clone();
            }
            // The worker died (panic); fall through and start a new one.
            *guard = None;
        }
        let (tx, rx) = mpsc::channel();
        let worker = Worker {
            bytes: self.bytes.clone(),
            format: self.format,
            processor: self.processor.clone(),
            orientation: self.orientation,
            window: self.window.clone(),
        };
        self.alive.store(true, Ordering::SeqCst);
        let alive = self.alive.clone();
        let _ = std::thread::Builder::new()
            .name("picviewer-animation".to_string())
            .stack_size(1024 * 1024)
            .spawn(move || {
                let _guard = AliveGuard(alive);
                worker.run(rx);
            });
        *guard = Some(tx.clone());
        tx
    }

    /// Send a request, restarting the worker once if it has died.
    fn send(&self, mut request: Request) -> bool {
        for _ in 0..2 {
            match self.sender().send(request) {
                Ok(()) => return true,
                Err(error) => request = error.0,
            }
        }
        false
    }
}

struct AliveGuard(Arc<AtomicBool>);

impl Drop for AliveGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

struct Worker {
    bytes: Arc<[u8]>,
    format: ImageFormat,
    processor: FrameProcessorFactory,
    orientation: Orientation,
    window: Arc<Mutex<FrameWindow>>,
}

impl Worker {
    fn run(self, rx: Receiver<Request>) {
        let mut processor = (self.processor)();
        let mut enumerator: Option<FrameEnumerator> = None;
        let mut next = 0usize;

        loop {
            let request = match rx.recv_timeout(WORKER_IDLE) {
                Ok(request) => request,
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            };
            // Seeking backwards (loop wrap, manual step) needs a fresh decoder
            // because GIF/WebP state is built sequentially from frame 0.
            if request.target < next {
                enumerator = None;
            }
            if enumerator.is_none() {
                match FrameEnumerator::new(&self.bytes, self.format) {
                    Ok(fresh) => {
                        enumerator = Some(fresh);
                        next = 0;
                    }
                    Err(_) => {
                        if let Some(done) = request.done {
                            let _ = done.send(());
                        }
                        continue;
                    }
                }
            }

            let mut decoded_error = false;
            while next <= request.target {
                let Some(frame) = enumerator.as_mut().and_then(FrameEnumerator::next) else {
                    decoded_error = true;
                    break;
                };
                // Decoders yield RGBA; switch to GPUI's BGRA before the colour
                // transform (which swaps back internally for moxcms).
                let mut buffer = frame.into_buffer();
                swap_to_bgra(&mut buffer);
                let frame = processor(Frame::new(buffer));
                let buffer = self.orientation.apply(frame.into_buffer());
                let render = frame::wrap(Frame::new(buffer));
                if let Ok(mut window) = self.window.lock() {
                    window.insert(next, render);
                }
                next += 1;
            }
            if decoded_error {
                // Truncated/corrupt tail: stop here but leave `next` as-is so a
                // later seek can restart from scratch.
                enumerator = None;
            }
            if let Some(done) = request.done {
                let _ = done.send(());
            }
        }
    }
}

enum FrameEnumerator {
    Image(image::Frames<'static>),
    Apng(ApngFrames),
}

impl FrameEnumerator {
    fn new(bytes: &Arc<[u8]>, format: ImageFormat) -> Result<Self, ImageError> {
        match format {
            ImageFormat::Gif => {
                let decoder = GifDecoder::new(Cursor::new(bytes.clone()))
                    .map_err(|error| format!("could not decode GIF: {error}"))?;
                let frames: image::Frames<'static> = decoder.into_frames();
                Ok(Self::Image(frames))
            }
            ImageFormat::WebP => {
                let mut decoder = WebPDecoder::new(Cursor::new(bytes.clone()))
                    .map_err(|error| format!("could not decode WebP: {error}"))?;
                if !decoder.has_animation() {
                    return Err("WebP is not animated".to_string().into());
                }
                let _ = decoder.set_background_color(image::Rgba([0, 0, 0, 0]));
                let frames: image::Frames<'static> = decoder.into_frames();
                Ok(Self::Image(frames))
            }
            ImageFormat::Png => Ok(Self::Apng(ApngFrames::new(bytes.clone())?)),
            other => Err(format!("lazy decoding is not supported for {other:?}").into()),
        }
    }

    fn next(&mut self) -> Option<Frame> {
        match self {
            Self::Image(frames) => frames.next().and_then(Result::ok),
            Self::Apng(frames) => frames.next_frame(),
        }
    }
}

#[cfg(test)]
mod tests {
    use image::{ImageBuffer, Rgba};

    use super::*;

    fn probe() -> RgbaImage {
        // 3x2 with distinct pixels so every orientation is distinguishable.
        ImageBuffer::from_fn(3, 2, |x, y| {
            Rgba([(x * 40) as u8, (y * 80) as u8, ((x + y) * 20) as u8, 255])
        })
    }

    #[test]
    fn bgra_transforms_match_the_image_crate() {
        let transforms = [
            ImageTransform::Rotate90,
            ImageTransform::Rotate180,
            ImageTransform::Rotate270,
            ImageTransform::Mirror,
            ImageTransform::Flip,
        ];
        let source = probe();
        let frame = frame::wrap(Frame::new(source.clone()));
        for transform in transforms {
            let expected = apply_single(source.clone(), transform);
            let actual = transform_frame(&frame, transform).expect("transform succeeds");
            assert_eq!(actual.size(), expected.dimensions(), "{transform:?}");
            assert_eq!(actual.bgra(), expected.as_raw(), "{transform:?}");
        }
    }

    #[test]
    fn orientation_composes_in_application_order() {
        let transforms = [
            ImageTransform::Rotate90,
            ImageTransform::Rotate180,
            ImageTransform::Rotate270,
            ImageTransform::Mirror,
            ImageTransform::Flip,
        ];
        for first in transforms {
            for second in transforms {
                let stepwise = apply_single(apply_single(probe(), first), second);
                let composed = Orientation::default()
                    .then(first)
                    .then(second)
                    .apply(probe());
                assert_eq!(
                    stepwise.as_raw(),
                    composed.as_raw(),
                    "{first:?} then {second:?} must match"
                );
            }
        }
    }

    #[test]
    fn repeated_requests_for_the_same_target_are_coalesced() {
        let processor: FrameProcessorFactory = Arc::new(|| Box::new(|frame: Frame| frame));
        let lazy = LazyAnimation::new(
            Arc::from(&b""[..]),
            ImageFormat::Gif,
            processor,
            1,
            Vec::new(),
        );
        lazy.alive.store(true, Ordering::SeqCst);

        assert!(lazy.mark_request(3));
        assert!(
            !lazy.mark_request(3),
            "the duplicate render tick is dropped"
        );
        assert!(lazy.mark_request(4));
        assert!(lazy.mark_request(3), "a backward seek is a new target");
        lazy.clear_request(3);
        assert!(lazy.mark_request(3), "a cleared request can be retried");
    }

    #[test]
    fn window_prefers_previous_frame_when_playhead_wrapped() {
        let mut window = FrameWindow::new(3);
        let tail = rgba_to_render(probe());
        window.insert(2, rgba_to_render(probe()));
        window.insert(3, tail.clone());
        // Playhead wrapped to 0; the last frame of the previous loop is the
        // best thing to show until frame 0 decodes.
        let nearest = window.nearest(0).expect("fallback frame");
        assert!(Arc::ptr_eq(&nearest, &tail));
    }

    #[test]
    fn window_evicts_oldest_and_finds_nearest() {
        let mut window = FrameWindow::new(2);
        window.insert(0, rgba_to_render(probe()));
        window.insert(1, rgba_to_render(probe()));
        window.insert(2, rgba_to_render(probe()));
        assert!(window.get(0).is_none(), "oldest frame is evicted");
        assert!(window.get(2).is_some());
        let nearest = window.nearest(1).expect("nearest frame");
        assert_eq!(nearest.size().0, 3);
    }

    #[test]
    fn evicted_frames_are_reported_for_atlas_cleanup() {
        let mut window = FrameWindow::new(1);
        window.insert(0, rgba_to_render(probe()));
        window.insert(1, rgba_to_render(probe()));
        // The resident frame and the evicted one are both still owned until
        // the UI drains the eviction queue.
        assert_eq!(window.images().len(), 2);
        assert_eq!(window.take_evicted().len(), 1);
        assert!(window.take_evicted().is_empty());
        assert_eq!(window.images().len(), 1);
    }
}
