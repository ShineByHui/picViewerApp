use super::*;

pub(super) type LoadResult = Result<ImageDocument, ImageError>;
pub(super) type LoadKey = (PathBuf, u16, ColorSpaceMode);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LoadPurpose {
    Open,
    Preload,
}

/// One in-flight decode. Open and preload both join the same job, so a file
/// that is already being preloaded is not decoded twice.
pub(super) struct LoadJob {
    pub(super) waiters: Vec<oneshot::Sender<LoadResult>>,
    pub(super) cache_result: bool,
}

// The probe exists only for the duration of a preload decision.
#[allow(clippy::large_enum_variant)]
pub(super) enum PreloadProbe {
    Decode(Option<ImageMeta>),
    Skip,
}

/// A prefetched document plus the rotation it was decoded with. Rotating the
/// viewer invalidates every entry, because the cache stores rotated pixels.
#[derive(Clone)]
pub(super) struct CachedDocument {
    pub(super) rotation: u16,
    pub(super) document: ImageDocument,
}

/// Process-wide cap for decoded-image caches. A single window may use its own
/// mode budget, but N windows must not multiply that into unbounded memory.
pub(super) const GLOBAL_CACHE_BUDGET: u64 = PRELOAD_EXTENDED_BUDGET;
static GLOBAL_CACHE_BYTES: AtomicU64 = AtomicU64::new(0);

pub(super) fn global_cache_bytes() -> u64 {
    GLOBAL_CACHE_BYTES.load(Ordering::Relaxed)
}

fn subtract_global_cache(bytes: u64) {
    let _ = GLOBAL_CACHE_BYTES.try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
        Some(current.saturating_sub(bytes))
    });
}

fn adjust_global(previous: u64, next: u64) {
    match next.cmp(&previous) {
        std::cmp::Ordering::Greater => {
            GLOBAL_CACHE_BYTES.fetch_add(next - previous, Ordering::Relaxed);
        }
        std::cmp::Ordering::Less => subtract_global_cache(previous - next),
        std::cmp::Ordering::Equal => {}
    }
}

pub(super) fn cache_over_global_budget() -> bool {
    global_cache_bytes() > GLOBAL_CACHE_BUDGET
}

pub(super) fn preload_budget(mode: i32) -> u64 {
    match mode {
        0 => 0,
        2 => PRELOAD_EXTENDED_BUDGET,
        _ => PRELOAD_ADJACENT_BUDGET,
    }
}

/// A metadata probe faster than this suggests the share answers quickly.
const FAST_NETWORK_PROBE_MS: f64 = 200.0;
/// Probe plus decode below this lets a network preload widen to two images
/// on each side and overlap three jobs.
const FAST_NETWORK_PRELOAD_MS: f64 = 500.0;
/// Above this a preload is too expensive to overlap at all.
const SLOW_NETWORK_PRELOAD_MS: f64 = 1_500.0;

/// How deep and how parallel the current preload window may be. Local folders
/// use the configured distance with no artificial limit; network shares derive
/// both from the measured cost of recent preloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PreloadPlan {
    /// Neighbours to preload after the folder cursor.
    ahead: usize,
    /// Neighbours to preload before the folder cursor.
    behind: usize,
    /// Probes plus decodes allowed to overlap.
    in_flight: usize,
}

impl PreloadPlan {
    fn local(distance: isize) -> Self {
        let depth = distance.max(0) as usize;
        Self {
            ahead: depth,
            behind: depth,
            in_flight: usize::MAX,
        }
    }

    /// Measured latency picks a window:
    ///
    /// | probe + decode | ahead | behind | in flight |
    /// | -------------- | ----- | ------ | --------- |
    /// | none yet       | 1     | 0      | 1         |
    /// | probe only     | 1     | 1 if fast | 2 if fast |
    /// | <= 500 ms      | 2     | 2      | 3         |
    /// | <= 1500 ms     | 1     | 1      | 2         |
    /// | slower         | 1     | 0      | 1         |
    ///
    /// The depths are capped by the configured preload distance in
    /// [`preload_offsets`], so Adjacent mode still only looks one away.
    fn network(probe_ms: Option<f64>, decode_ms: Option<f64>) -> Self {
        let Some(probe_ms) = probe_ms else {
            return Self {
                ahead: 1,
                behind: 0,
                in_flight: 1,
            };
        };
        let Some(decode_ms) = decode_ms else {
            // A quick probe proves the share is reachable, but until one
            // decode has been measured keep the one-each-side window.
            let quick = probe_ms < FAST_NETWORK_PROBE_MS;
            return Self {
                ahead: 1,
                behind: usize::from(quick),
                in_flight: if quick { 2 } else { 1 },
            };
        };
        let cost = probe_ms + decode_ms;
        if cost <= FAST_NETWORK_PRELOAD_MS {
            Self {
                ahead: 2,
                behind: 2,
                in_flight: 3,
            }
        } else if cost <= SLOW_NETWORK_PRELOAD_MS {
            Self {
                ahead: 1,
                behind: 1,
                in_flight: 2,
            }
        } else {
            Self {
                ahead: 1,
                behind: 0,
                in_flight: 1,
            }
        }
    }
}

/// Offsets to preload around the folder cursor, nearest-first and forward
/// before backward.
///
/// Local folders use the configured distance on both sides. Network shares
/// use the measured window, never wider than the configured distance.
/// `direction` restricts the result to one side while a slideshow runs: it only
/// travels one way, and preloading the side it just left would re-decode images
/// it will not revisit.
fn preload_offsets(
    network: bool,
    distance: isize,
    plan: PreloadPlan,
    direction: Option<isize>,
) -> Vec<isize> {
    let mut offsets = if !network {
        (-distance..=distance)
            .filter(|offset| *offset != 0)
            .collect::<Vec<_>>()
    } else {
        let limit = distance.max(0) as usize;
        let ahead = plan.ahead.min(limit);
        let behind = plan.behind.min(limit);
        let mut offsets = Vec::with_capacity(ahead + behind);
        for step in 1..=ahead.max(behind) as isize {
            if step <= ahead as isize {
                offsets.push(step);
            }
            if step <= behind as isize {
                offsets.push(-step);
            }
        }
        offsets
    };
    if let Some(direction) = direction {
        offsets.retain(|offset| offset.signum() == direction);
    }
    offsets
}

/// Decoded-image cache, in-flight decodes and preload bookkeeping for one
/// window. It owns the byte accounting; the window only decides what to load.
#[derive(Default)]
pub(super) struct DocumentService {
    pub(super) load_jobs: HashMap<LoadKey, LoadJob>,
    pub(super) cache: HashMap<PathBuf, CachedDocument>,
    pub(super) cache_order: VecDeque<PathBuf>,
    pub(super) cache_bytes: u64,
    pub(super) cache_budget: u64,
    /// Bytes held by the currently displayed document (not the preload cache).
    pub(super) current_bytes: u64,
    /// Bytes held by the proxy kept for zoom-out (not the preload cache).
    pub(super) backup_bytes: u64,
    /// Paths currently probing metadata before a preload decode starts.
    pub(super) preload_inflight: HashSet<PathBuf>,
    /// Paths whose preload decode is now running.
    pub(super) preload_decoding: HashSet<PathBuf>,
    /// EWMA of metadata-probe duration; `None` until one has been measured.
    pub(super) preload_probe_ms: Option<f64>,
    /// EWMA of preload decode duration; `None` until one has completed.
    pub(super) preload_decode_ms: Option<f64>,
    /// Whether the last preload schedule targeted a network share.
    pub(super) preload_network: bool,
    pub(super) preload_mode: i32,
}

impl DocumentService {
    /// Metadata probes plus preload decodes currently in flight.
    pub(super) fn preloads_in_flight(&self) -> usize {
        self.preload_inflight.len() + self.preload_decoding.len()
    }

    /// Feed one probe duration into the EWMA used to throttle network
    /// preloads.
    pub(super) fn record_preload_probe(&mut self, elapsed: std::time::Duration) {
        let millis = elapsed.as_secs_f64() * 1000.0;
        self.preload_probe_ms = Some(match self.preload_probe_ms {
            Some(previous) => previous * 0.7 + millis * 0.3,
            None => millis,
        });
    }

    /// Feed one preload decode duration into the same adaptive decision.
    pub(super) fn record_preload_decode(&mut self, elapsed: std::time::Duration) {
        let millis = elapsed.as_secs_f64() * 1000.0;
        self.preload_decode_ms = Some(match self.preload_decode_ms {
            Some(previous) => previous * 0.7 + millis * 0.3,
            None => millis,
        });
    }

    pub(super) fn has_load_job(&self, path: &Path) -> bool {
        self.load_jobs
            .keys()
            .any(|(job_path, _, _)| job_path == path)
    }

    /// Take a cached document if rotation and color mode still match.
    ///
    /// The caller must verify the file has not changed; `open_path` checks its
    /// size on the background executor so a slow or sleeping volume cannot
    /// stall the UI thread.
    pub(super) fn take_cached(
        &mut self,
        path: &Path,
        rotation: u16,
        mode: ColorSpaceMode,
    ) -> Option<ImageDocument> {
        let cached = self.cache.get(path)?;
        if cached.rotation != rotation || cached.document.color_mode != mode {
            self.remove_cached(path);
            return None;
        }
        let document = cached.document.clone();
        self.remove_cached(path);
        Some(document)
    }

    pub(super) fn remove_cached(&mut self, path: &Path) {
        if let Some(cached) = self.cache.remove(path) {
            let bytes = cached.document.memory_estimate();
            self.cache_bytes = self.cache_bytes.saturating_sub(bytes);
            subtract_global_cache(bytes);
        }
        self.cache_order.retain(|entry| entry.as_path() != path);
    }

    pub(super) fn clear_cache(&mut self) {
        subtract_global_cache(self.cache_bytes);
        self.cache.clear();
        self.cache_order.clear();
        self.cache_bytes = 0;
    }

    /// Account the displayed document in the process-wide budget.
    ///
    /// The current image is not part of the preload cache, but it is still
    /// decoded pixels; counting it keeps several windows with large images
    /// from exceeding the global budget unchecked.
    pub(super) fn set_current_document_bytes(&mut self, bytes: u64) {
        let previous = std::mem::replace(&mut self.current_bytes, bytes);
        adjust_global(previous, bytes);
    }

    /// Account the proxy kept for zoom-out in the process-wide budget.
    pub(super) fn set_backup_document_bytes(&mut self, bytes: u64) {
        let previous = std::mem::replace(&mut self.backup_bytes, bytes);
        adjust_global(previous, bytes);
    }

    pub(super) fn insert_cache(
        &mut self,
        document: ImageDocument,
        rotation: u16,
        current_path: Option<&Path>,
        cx: &mut Context<MainWindow>,
    ) {
        let Some(path) = document.origin.file_path().map(Path::to_path_buf) else {
            return;
        };
        if self.cache_budget == 0 || current_path == Some(path.as_path()) {
            return;
        }
        let bytes = document.memory_estimate();
        // One document may use the whole budget: film-size photos decode to
        // more than half of Adjacent's 256 MiB, and rejecting them meant every
        // preload was decoded and thrown away again.
        if bytes == 0 || bytes > self.cache_budget {
            return;
        }
        // Preloading a long animation would pin hundreds of megabytes for a
        // file the user may never open; above 32 MiB decoded it is re-decoded.
        const MAX_PRELOADED_ANIMATION_BYTES: u64 = 32 * 1024 * 1024;
        if document.is_animated() && bytes > MAX_PRELOADED_ANIMATION_BYTES {
            return;
        }
        self.remove_cached(&path);
        self.cache_bytes = self.cache_bytes.saturating_add(bytes);
        GLOBAL_CACHE_BYTES.fetch_add(bytes, Ordering::Relaxed);
        self.cache
            .insert(path.clone(), CachedDocument { rotation, document });
        self.cache_order.push_back(path);
        self.trim_cache();

        if cache_over_global_budget() {
            let entity_id = cx.entity().entity_id();
            cx.defer(move |cx| crate::windows::trim_other_window_caches(cx, entity_id));
        }
    }

    /// One-line cache snapshot for memory diagnosis (`PICVIEWER_LOG=debug`).
    pub(super) fn log_cache_stats(&self, event: &str) {
        // RSS is what the OS actually charges the process; comparing it with
        // the tracked bytes tells allocator retention apart from a leak.
        let rss_mib = crate::platform::current()
            .process_resident_bytes()
            .map(|bytes| bytes as f64 / 1_048_576.0)
            .unwrap_or(-1.0);
        crate::log_debug!(
            "cache [{}]: {} entries, {:.1} MiB cached + {:.1} MiB current + {:.1} MiB backup; {} live frame(s), {:.1} MiB global, {:.0} MiB budget; RSS {:.1} MiB",
            event,
            self.cache.len(),
            self.cache_bytes as f64 / 1_048_576.0,
            self.current_bytes as f64 / 1_048_576.0,
            self.backup_bytes as f64 / 1_048_576.0,
            crate::frame_bridge::live_frame_count(),
            global_cache_bytes() as f64 / 1_048_576.0,
            self.cache_budget as f64 / 1_048_576.0,
            rss_mib,
        );
    }

    pub(super) fn trim_cache(&mut self) {
        while self.cache_bytes > self.cache_budget
            || self.cache.len() > 32
            || cache_over_global_budget()
        {
            let Some(oldest) = self.cache_order.pop_front() else {
                break;
            };
            if let Some(cached) = self.cache.remove(&oldest) {
                let bytes = cached.document.memory_estimate();
                self.cache_bytes = self.cache_bytes.saturating_sub(bytes);
                subtract_global_cache(bytes);
            }
        }
    }

    /// Join or start the shared decode for `path`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_load_job(
        &mut self,
        path: PathBuf,
        rotation: u16,
        mode: ColorSpaceMode,
        known_meta: Option<ImageMeta>,
        purpose: LoadPurpose,
        current_path: Option<PathBuf>,
        cx: &mut Context<MainWindow>,
    ) -> Option<oneshot::Receiver<LoadResult>> {
        let key = (path.clone(), rotation, mode);

        if let Some(job) = self.load_jobs.get_mut(&key) {
            if purpose == LoadPurpose::Preload {
                job.cache_result = true;
                return None;
            }
            let (sender, receiver) = oneshot::channel();
            job.waiters.push(sender);
            return Some(receiver);
        }

        let mut waiters = Vec::new();
        let receiver = if purpose == LoadPurpose::Open {
            let (sender, receiver) = oneshot::channel();
            waiters.push(sender);
            Some(receiver)
        } else {
            None
        };
        self.load_jobs.insert(
            key.clone(),
            LoadJob {
                waiters,
                cache_result: purpose == LoadPurpose::Preload,
            },
        );

        let background_path = path.clone();
        // The file the user is opening must not queue behind preloads or scans.
        let priority = if purpose == LoadPurpose::Open {
            Priority::High
        } else {
            Priority::Low
        };
        let task = cx
            .background_executor()
            .spawn_with_priority(priority, async move {
                let started = Instant::now();
                let loaded = match known_meta {
                    Some(meta) => ImageDocument::load_with_known_meta(&background_path, mode, meta),
                    None => ImageDocument::load_with(&background_path, mode),
                };
                let result = loaded.and_then(|document| document.rotated(rotation));
                let elapsed = started.elapsed();
                match &result {
                    Ok(document) => crate::log_debug!(
                        "decode {} ({}x{}, {} frame(s)) took {elapsed:?}",
                        background_path.display(),
                        document.meta.width,
                        document.meta.height,
                        document.meta.frames.max(1)
                    ),
                    Err(error) => crate::log_debug!(
                        "decode {} failed after {elapsed:?}: {error}",
                        background_path.display()
                    ),
                }
                (result, elapsed)
            });
        cx.spawn(async move |this, cx| {
            let (result, elapsed) = task.await;
            this.update(cx, |this, cx| {
                let Some(job) = this.service.load_jobs.remove(&key) else {
                    return;
                };
                this.service.preload_decoding.remove(&key.0);
                if job.cache_result {
                    this.service.record_preload_decode(elapsed);
                }
                if job.cache_result
                    && mode == color_mode(cx)
                    && let Ok(document) = &result
                {
                    this.service.insert_cache(
                        document.clone(),
                        rotation,
                        current_path.as_deref(),
                        cx,
                    );
                }
                for waiter in job.waiters {
                    let _ = waiter.send(result.clone());
                }
            })
            .ok();
        })
        .detach();

        receiver
    }

    /// Preload `path` after a metadata probe decides whether it is worth it.
    pub(super) fn spawn_preload(
        &mut self,
        path: PathBuf,
        rotation: u16,
        mode: ColorSpaceMode,
        current_path: Option<PathBuf>,
        cx: &mut Context<MainWindow>,
    ) {
        if self.cache.contains_key(&path)
            || self.preload_inflight.contains(&path)
            || self.has_load_job(&path)
        {
            return;
        }
        self.preload_inflight.insert(path.clone());

        let background_path = path.clone();
        let budget = self.cache_budget;
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::Low, async move {
                let started = Instant::now();
                let probe = crate::image_document::ImageMeta::read(&background_path);
                let elapsed = started.elapsed();
                crate::log_debug!(
                    "preload probe {} took {elapsed:?}",
                    background_path.display()
                );
                let outcome = match probe {
                    Ok(meta) => {
                        if meta.file_size > budget / 2
                            || meta.width as u64 * meta.height as u64 * 4 > budget
                        {
                            PreloadProbe::Skip
                        } else {
                            const MAX_PRELOADED_ANIMATION_FILE: u64 = 16 * 1024 * 1024;
                            let extension = background_path
                                .extension()
                                .and_then(|extension| extension.to_str())
                                .map(|extension| extension.to_ascii_lowercase());
                            let animated = matches!(
                                meta.format,
                                image::ImageFormat::Gif | image::ImageFormat::WebP
                            ) || matches!(extension.as_deref(), Some("apng"));
                            if animated && meta.file_size > MAX_PRELOADED_ANIMATION_FILE {
                                PreloadProbe::Skip
                            } else {
                                PreloadProbe::Decode(Some(meta))
                            }
                        }
                    }
                    Err(_) => PreloadProbe::Decode(None),
                };
                (outcome, elapsed)
            });

        cx.spawn(async move |this, cx| {
            let (probe, elapsed) = task.await;
            this.update(cx, |this, cx| {
                this.service.record_preload_probe(elapsed);
                this.service.preload_inflight.remove(&path);
                let PreloadProbe::Decode(meta) = probe else {
                    return;
                };
                if this.service.cache_budget == 0 || this.service.cache.contains_key(&path) {
                    return;
                }
                this.service.preload_decoding.insert(path.clone());
                this.service.start_load_job(
                    path,
                    rotation,
                    mode,
                    meta,
                    LoadPurpose::Preload,
                    current_path,
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    /// Preload neighbors around the current folder cursor.
    ///
    /// `slideshow_direction` is `Some(1)`/`Some(-1)` while a slideshow runs so
    /// only the side it travels toward is preloaded; `None` preloads both ways
    /// (manual browsing, where the user may step back).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn schedule_preload(
        &mut self,
        folder: Option<&Folder>,
        settings: &Settings,
        rotation: u16,
        mode: ColorSpaceMode,
        current_path: Option<PathBuf>,
        slideshow_direction: Option<isize>,
        cx: &mut Context<MainWindow>,
    ) {
        if settings.preloading_mode <= 0 {
            return;
        }
        let Some(folder) = folder else {
            return;
        };
        let distance = if settings.preloading_mode >= 2 { 4 } else { 1 };
        let network = crate::platform::current().is_network_path(&folder.dir);
        if network && !self.preload_network {
            // Measurements from a local folder say nothing about this share.
            self.preload_probe_ms = None;
            self.preload_decode_ms = None;
        }
        self.preload_network = network;
        let plan = if network {
            PreloadPlan::network(self.preload_probe_ms, self.preload_decode_ms)
        } else {
            PreloadPlan::local(distance)
        };
        for offset in preload_offsets(network, distance, plan, slideshow_direction) {
            // A network share is a single link; keep the in-flight preload
            // count within the measured plan so it cannot compete with the
            // foreground load.
            if self.preloads_in_flight() >= plan.in_flight {
                break;
            }
            let Some(path) = folder.peek(offset, settings.loop_folders_enabled).cloned() else {
                continue;
            };
            self.spawn_preload(path, rotation, mode, current_path.clone(), cx);
        }
    }
}

impl Drop for DocumentService {
    fn drop(&mut self) {
        subtract_global_cache(
            self.cache_bytes
                .saturating_add(self.current_bytes)
                .saturating_add(self.backup_bytes),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_document() -> (PathBuf, ImageDocument) {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/demo.jpg");
        let document = ImageDocument::load(&path).expect("decode demo image");
        (path, document)
    }

    #[test]
    fn cache_hit_returns_and_removes_the_document() {
        let (path, document) = demo_document();
        let mut service = DocumentService::default();
        service.cache.insert(
            path.clone(),
            CachedDocument {
                rotation: 0,
                document: document.clone(),
            },
        );

        let cached = service.take_cached(&path, 0, document.color_mode);
        assert!(cached.is_some());
        assert!(service.cache.is_empty());
    }

    #[test]
    fn rotation_and_color_mode_mismatches_invalidate_the_cache() {
        let (path, document) = demo_document();
        let mut service = DocumentService::default();
        service.cache.insert(
            path.clone(),
            CachedDocument {
                rotation: 0,
                document: document.clone(),
            },
        );
        assert!(
            service
                .take_cached(&path, 90, document.color_mode)
                .is_none()
        );
        assert!(service.cache.is_empty());

        service.cache.insert(
            path.clone(),
            CachedDocument {
                rotation: 0,
                document: document.clone(),
            },
        );
        let other_mode = match document.color_mode {
            ColorSpaceMode::Disabled => ColorSpaceMode::Srgb,
            _ => ColorSpaceMode::Disabled,
        };
        assert!(service.take_cached(&path, 0, other_mode).is_none());
        assert!(service.cache.is_empty());
    }

    #[test]
    fn clear_cache_empties_entries_and_accounting() {
        let (path, document) = demo_document();
        let mut service = DocumentService::default();
        service.cache_bytes = document.memory_estimate();
        service.cache.insert(
            path.clone(),
            CachedDocument {
                rotation: 0,
                document,
            },
        );
        service.cache_order.push_back(path);

        service.clear_cache();

        assert!(service.cache.is_empty());
        assert!(service.cache_order.is_empty());
        assert_eq!(service.cache_bytes, 0);
    }

    #[test]
    fn backup_document_bytes_replace_instead_of_accumulating() {
        let mut service = DocumentService::default();
        service.set_backup_document_bytes(100);
        assert_eq!(service.backup_bytes, 100);
        service.set_backup_document_bytes(40);
        assert_eq!(service.backup_bytes, 40);
        service.set_backup_document_bytes(0);
        assert_eq!(service.backup_bytes, 0);
    }

    #[test]
    fn current_document_bytes_replace_instead_of_accumulating() {
        let mut service = DocumentService::default();
        service.set_current_document_bytes(100);
        assert_eq!(service.current_bytes, 100);
        service.set_current_document_bytes(40);
        assert_eq!(service.current_bytes, 40);
        service.set_current_document_bytes(0);
        assert_eq!(service.current_bytes, 0);
    }

    fn preload_plan(ahead: usize, behind: usize, in_flight: usize) -> PreloadPlan {
        PreloadPlan {
            ahead,
            behind,
            in_flight,
        }
    }

    #[test]
    fn network_plan_starts_conservative() {
        let plan = PreloadPlan::network(None, None);
        assert_eq!(plan, preload_plan(1, 0, 1));
        assert_eq!(preload_offsets(true, 1, plan, None), vec![1]);
        assert_eq!(preload_offsets(true, 4, plan, None), vec![1]);
    }

    #[test]
    fn network_plan_keeps_one_each_side_until_a_decode_is_measured() {
        assert_eq!(
            PreloadPlan::network(Some(100.0), None),
            preload_plan(1, 1, 2)
        );
        assert_eq!(
            PreloadPlan::network(Some(300.0), None),
            preload_plan(1, 0, 1)
        );
    }

    #[test]
    fn network_plan_widens_and_narrows_with_measured_cost() {
        let fast = PreloadPlan::network(Some(100.0), Some(300.0));
        assert_eq!(fast, preload_plan(2, 2, 3));
        // Extended mode looks two ahead each way, forward before backward.
        assert_eq!(preload_offsets(true, 4, fast, None), vec![1, -1, 2, -2]);
        // Adjacent mode still only looks one image away.
        assert_eq!(preload_offsets(true, 1, fast, None), vec![1, -1]);

        let moderate = PreloadPlan::network(Some(150.0), Some(600.0));
        assert_eq!(moderate, preload_plan(1, 1, 2));
        assert_eq!(preload_offsets(true, 4, moderate, None), vec![1, -1]);

        let slow = PreloadPlan::network(Some(300.0), Some(2_000.0));
        assert_eq!(slow, preload_plan(1, 0, 1));
        assert_eq!(preload_offsets(true, 4, slow, None), vec![1]);
    }

    #[test]
    fn local_preload_checks_both_directions() {
        assert_eq!(
            preload_offsets(false, 1, PreloadPlan::local(1), None),
            vec![-1, 1]
        );
        assert_eq!(
            preload_offsets(false, 4, PreloadPlan::local(4), None),
            vec![-4, -3, -2, -1, 1, 2, 3, 4]
        );
    }

    #[test]
    fn slideshow_preloads_only_the_travel_direction() {
        // Forward slideshow: keep the ahead side, drop the side just left.
        assert_eq!(
            preload_offsets(false, 1, PreloadPlan::local(1), Some(1)),
            vec![1]
        );
        assert_eq!(
            preload_offsets(false, 4, PreloadPlan::local(4), Some(1)),
            vec![1, 2, 3, 4]
        );
        // Reversed slideshow mirrors it.
        assert_eq!(
            preload_offsets(false, 4, PreloadPlan::local(4), Some(-1)),
            vec![-4, -3, -2, -1]
        );
        // Network shares are filtered the same way.
        let fast = PreloadPlan::network(Some(100.0), Some(300.0));
        assert_eq!(preload_offsets(true, 4, fast, Some(1)), vec![1, 2]);
        assert_eq!(preload_offsets(true, 4, fast, Some(-1)), vec![-1, -2]);
    }

    #[test]
    fn preload_decode_ewma_smooths_the_measurement() {
        let mut service = DocumentService::default();
        service.record_preload_decode(std::time::Duration::from_millis(100));
        assert_eq!(service.preload_decode_ms, Some(100.0));
        service.record_preload_decode(std::time::Duration::from_millis(200));
        let value = service.preload_decode_ms.unwrap();
        assert!((value - 130.0).abs() < 0.001);
    }

    #[test]
    fn preload_probe_ewma_smooths_the_measurement() {
        let mut service = DocumentService::default();
        service.record_preload_probe(std::time::Duration::from_millis(100));
        assert_eq!(service.preload_probe_ms, Some(100.0));
        service.record_preload_probe(std::time::Duration::from_millis(200));
        let value = service.preload_probe_ms.unwrap();
        assert!((value - 130.0).abs() < 0.001);
    }
}
