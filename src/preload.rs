//! Decode-preload window policy shared by every viewer window.
//!
//! The measurements are process-wide: two windows on the same network share
//! must not each open their own probe/decode fan-out.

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
pub(crate) struct PreloadPlan {
    /// Neighbours to preload after the folder cursor.
    pub(crate) ahead: usize,
    /// Neighbours to preload before the folder cursor.
    pub(crate) behind: usize,
    /// Probes plus decodes allowed to overlap.
    pub(crate) in_flight: usize,
}

impl PreloadPlan {
    pub(crate) fn local(distance: isize) -> Self {
        let depth = distance.max(0) as usize;
        Self {
            ahead: depth,
            behind: depth,
            in_flight: usize::MAX,
        }
    }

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

/// Process-wide probe/decode EWMAs. Switching between local and network paths
/// discards measurements that belong to the other kind of volume.
#[derive(Default)]
pub(crate) struct PreloadMetrics {
    network: bool,
    probe_ms: Option<f64>,
    decode_ms: Option<f64>,
}

impl PreloadMetrics {
    pub(crate) fn plan(&mut self, network: bool, distance: isize) -> PreloadPlan {
        if network != self.network {
            self.probe_ms = None;
            self.decode_ms = None;
        }
        self.network = network;
        if network {
            PreloadPlan::network(self.probe_ms, self.decode_ms)
        } else {
            PreloadPlan::local(distance)
        }
    }

    pub(crate) fn record_probe(&mut self, elapsed: std::time::Duration) {
        let millis = elapsed.as_secs_f64() * 1000.0;
        self.probe_ms = Some(match self.probe_ms {
            Some(previous) => previous * 0.7 + millis * 0.3,
            None => millis,
        });
    }

    pub(crate) fn record_decode(&mut self, elapsed: std::time::Duration) {
        let millis = elapsed.as_secs_f64() * 1000.0;
        self.decode_ms = Some(match self.decode_ms {
            Some(previous) => previous * 0.7 + millis * 0.3,
            None => millis,
        });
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
pub(crate) fn preload_offsets(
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

#[cfg(test)]
mod tests {
    use super::*;

    fn expected(ahead: usize, behind: usize, in_flight: usize) -> PreloadPlan {
        PreloadPlan {
            ahead,
            behind,
            in_flight,
        }
    }

    #[test]
    fn network_plan_starts_conservative() {
        let plan = PreloadPlan::network(None, None);
        assert_eq!(plan, expected(1, 0, 1));
        assert_eq!(preload_offsets(true, 1, plan, None), vec![1]);
        assert_eq!(preload_offsets(true, 4, plan, None), vec![1]);
    }

    #[test]
    fn network_plan_keeps_one_each_side_until_a_decode_is_measured() {
        assert_eq!(
            PreloadPlan::network(Some(100.0), None),
            expected(1, 1, 2)
        );
        assert_eq!(
            PreloadPlan::network(Some(300.0), None),
            expected(1, 0, 1)
        );
    }

    #[test]
    fn network_plan_widens_and_narrows_with_measured_cost() {
        let fast = PreloadPlan::network(Some(100.0), Some(300.0));
        assert_eq!(fast, expected(2, 2, 3));
        assert_eq!(preload_offsets(true, 4, fast, None), vec![1, -1, 2, -2]);
        assert_eq!(preload_offsets(true, 1, fast, None), vec![1, -1]);

        let moderate = PreloadPlan::network(Some(150.0), Some(600.0));
        assert_eq!(moderate, expected(1, 1, 2));
        assert_eq!(preload_offsets(true, 4, moderate, None), vec![1, -1]);

        let slow = PreloadPlan::network(Some(300.0), Some(2_000.0));
        assert_eq!(slow, expected(1, 0, 1));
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
        assert_eq!(
            preload_offsets(false, 1, PreloadPlan::local(1), Some(1)),
            vec![1]
        );
        assert_eq!(
            preload_offsets(false, 4, PreloadPlan::local(4), Some(1)),
            vec![1, 2, 3, 4]
        );
        assert_eq!(
            preload_offsets(false, 4, PreloadPlan::local(4), Some(-1)),
            vec![-4, -3, -2, -1]
        );
        let fast = PreloadPlan::network(Some(100.0), Some(300.0));
        assert_eq!(preload_offsets(true, 4, fast, Some(1)), vec![1, 2]);
        assert_eq!(preload_offsets(true, 4, fast, Some(-1)), vec![-1, -2]);
    }

    #[test]
    fn metrics_smooth_and_reset_when_the_volume_kind_changes() {
        let mut metrics = PreloadMetrics::default();
        metrics.record_probe(std::time::Duration::from_millis(100));
        metrics.record_probe(std::time::Duration::from_millis(200));
        assert!((metrics.probe_ms.unwrap() - 130.0).abs() < 0.001);
        metrics.record_decode(std::time::Duration::from_millis(100));
        assert_eq!(metrics.decode_ms, Some(100.0));

        assert_eq!(metrics.plan(false, 4), PreloadPlan::local(4));
        assert_eq!(metrics.plan(true, 4), PreloadPlan::network(None, None));
        assert!(metrics.probe_ms.is_none());
        assert!(metrics.decode_ms.is_none());
    }
}