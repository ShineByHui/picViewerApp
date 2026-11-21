//! Process-wide in-flight decode jobs and preload markers.
//!
//! A file is decoded at most once even when several viewer windows want it:
//! openers join the existing job and receive the same result. Completion is
//! drained from this registry on the app context, so a window closing while
//! its job is still running does not strand another window's waiter.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

#[cfg(debug_assertions)]
use std::collections::VecDeque;

use futures::channel::oneshot;

use crate::errors::ImageError;
use crate::image_document::{ColorSpaceMode, ImageDocument};

pub(crate) type LoadKey = (PathBuf, u16, ColorSpaceMode);
pub(crate) type LoadResult = Result<ImageDocument, ImageError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoadPurpose {
    Open,
    Preload,
}

pub(crate) struct LoadJob {
    pub(crate) waiters: Vec<oneshot::Sender<LoadResult>>,
    pub(crate) cache_result: bool,
    /// Entity id of the window that started the decode; its preload budget
    /// and cache accounting own the result when `cache_result` is set.
    pub(crate) owner: u64,
    pub(crate) rotation: u16,
    pub(crate) mode: ColorSpaceMode,
    pub(crate) current_path: Option<PathBuf>,
}

pub(crate) enum JobStart {
    /// No job existed; the caller must spawn the decode.
    Start {
        receiver: Option<oneshot::Receiver<LoadResult>>,
    },
    /// The caller joined an existing job.
    Joined {
        receiver: Option<oneshot::Receiver<LoadResult>>,
    },
}

#[derive(Default)]
pub(crate) struct DecodeJobs {
    jobs: HashMap<LoadKey, LoadJob>,
    /// Metadata probes currently running before a preload decode starts,
    /// tagged with the window that started them so a slideshow stop can tell
    /// when that window's last in-flight preload has drained.
    probes: HashMap<PathBuf, u64>,
    /// Paths whose preload decode is queued/running.
    decodes: HashSet<PathBuf>,
    /// Recent finished decodes per path, for multi-window regression tests.
    /// Bounded so a long browsing session does not retain every path.
    #[cfg(debug_assertions)]
    completed: VecDeque<(PathBuf, u64)>,
}

impl DecodeJobs {
    pub(crate) fn start_or_join(
        &mut self,
        key: LoadKey,
        rotation: u16,
        mode: ColorSpaceMode,
        purpose: LoadPurpose,
        owner: u64,
        current_path: Option<PathBuf>,
    ) -> JobStart {
        if let Some(job) = self.jobs.get_mut(&key) {
            if purpose == LoadPurpose::Preload {
                job.cache_result = true;
                return JobStart::Joined { receiver: None };
            }
            let (sender, receiver) = oneshot::channel();
            job.waiters.push(sender);
            return JobStart::Joined {
                receiver: Some(receiver),
            };
        }

        let (receiver, waiters) = if purpose == LoadPurpose::Open {
            let (sender, receiver) = oneshot::channel();
            (Some(receiver), vec![sender])
        } else {
            (None, Vec::new())
        };
        self.jobs.insert(
            key,
            LoadJob {
                waiters,
                cache_result: purpose == LoadPurpose::Preload,
                owner,
                rotation,
                mode,
                current_path,
            },
        );
        JobStart::Start { receiver }
    }

    /// Remove a finished job. The caller sends the result to its waiters.
    pub(crate) fn complete(&mut self, key: &LoadKey) -> Option<LoadJob> {
        self.decodes.remove(&key.0);
        let job = self.jobs.remove(key);
        #[cfg(debug_assertions)]
        if job.is_some() {
            if let Some((_, count)) = self
                .completed
                .iter_mut()
                .find(|(candidate, _)| candidate == &key.0)
            {
                *count += 1;
            } else {
                self.completed.push_back((key.0.clone(), 1));
                while self.completed.len() > 64 {
                    self.completed.pop_front();
                }
            }
        }
        job
    }

    #[cfg(debug_assertions)]
    pub(crate) fn completed_count(&self, path: &Path) -> u64 {
        self.completed
            .iter()
            .find(|(candidate, _)| candidate == path)
            .map(|(_, count)| *count)
            .unwrap_or(0)
    }

    pub(crate) fn begin_probe(&mut self, path: &Path, owner: u64) -> bool {
        self.probes.insert(path.to_path_buf(), owner).is_none()
    }

    pub(crate) fn finish_probe(&mut self, path: &Path) {
        self.probes.remove(path);
    }

    pub(crate) fn begin_decode(&mut self, path: &Path) {
        self.decodes.insert(path.to_path_buf());
    }

    pub(crate) fn has_preload_work(&self, path: &Path) -> bool {
        self.probes.contains_key(path)
            || self.decodes.contains(path)
            || self.jobs.keys().any(|(job_path, _, _)| job_path == path)
    }

    pub(crate) fn preloads_in_flight(&self) -> usize {
        self.probes.len() + self.decodes.len()
    }

    /// Whether any probe or decode started by `owner` is still running.
    pub(crate) fn owner_has_work(&self, owner: u64) -> bool {
        self.probes
            .values()
            .any(|probe_owner| *probe_owner == owner)
            || self.jobs.values().any(|job| job.owner == owner)
    }

    #[cfg(test)]
    fn job_count(&self) -> usize {
        self.jobs.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> LoadKey {
        (PathBuf::from(name), 0, ColorSpaceMode::Disabled)
    }

    #[test]
    fn second_open_joins_the_same_job() {
        let mut jobs = DecodeJobs::default();
        let first = jobs.start_or_join(
            key("a.png"),
            0,
            ColorSpaceMode::Disabled,
            LoadPurpose::Open,
            1,
            None,
        );
        assert!(matches!(first, JobStart::Start { receiver: Some(_) }));

        let second = jobs.start_or_join(
            key("a.png"),
            0,
            ColorSpaceMode::Disabled,
            LoadPurpose::Open,
            2,
            None,
        );
        assert!(matches!(second, JobStart::Joined { receiver: Some(_) }));
        assert_eq!(jobs.job_count(), 1);
    }

    #[test]
    fn preload_join_requests_a_cache_result() {
        let mut jobs = DecodeJobs::default();
        jobs.start_or_join(
            key("b.png"),
            0,
            ColorSpaceMode::Disabled,
            LoadPurpose::Open,
            1,
            None,
        );
        let joined = jobs.start_or_join(
            key("b.png"),
            0,
            ColorSpaceMode::Disabled,
            LoadPurpose::Preload,
            2,
            None,
        );
        assert!(matches!(joined, JobStart::Joined { receiver: None }));
        let job = jobs.jobs.get(&key("b.png")).unwrap();
        assert!(job.cache_result);
    }

    #[test]
    fn preload_markers_block_duplicate_probes() {
        let mut jobs = DecodeJobs::default();
        assert!(jobs.begin_probe(Path::new("c.png"), 1));
        assert!(!jobs.begin_probe(Path::new("c.png"), 1));
        assert!(jobs.has_preload_work(Path::new("c.png")));
        assert_eq!(jobs.preloads_in_flight(), 1);
        jobs.finish_probe(Path::new("c.png"));
        assert!(!jobs.has_preload_work(Path::new("c.png")));
    }

    #[test]
    fn owner_work_counts_probes_and_jobs() {
        let mut jobs = DecodeJobs::default();
        assert!(jobs.begin_probe(Path::new("e.png"), 5));
        assert!(jobs.owner_has_work(5));
        assert!(!jobs.owner_has_work(6));
        jobs.finish_probe(Path::new("e.png"));
        assert!(!jobs.owner_has_work(5));

        jobs.start_or_join(
            key("f.png"),
            0,
            ColorSpaceMode::Disabled,
            LoadPurpose::Preload,
            5,
            None,
        );
        assert!(jobs.owner_has_work(5));
        jobs.complete(&key("f.png"));
        assert!(!jobs.owner_has_work(5));
    }

    #[test]
    fn completion_removes_the_job_and_decode_marker() {
        let mut jobs = DecodeJobs::default();
        jobs.start_or_join(
            key("d.png"),
            0,
            ColorSpaceMode::Disabled,
            LoadPurpose::Open,
            1,
            None,
        );
        jobs.begin_decode(Path::new("d.png"));
        assert!(jobs.complete(&key("d.png")).is_some());
        assert_eq!(jobs.job_count(), 0);
        assert!(!jobs.has_preload_work(Path::new("d.png")));
    }
}
