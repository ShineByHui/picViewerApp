//! Culling review state: in-memory keep/reject marks for a folder session.
//!
//! The session is deliberately pure and path-keyed: marks survive folder
//! re-sorts, network-scan preview/final replacements and reloads because they
//! follow the file rather than its transient index. Nothing here touches the
//! filesystem; copying the kept files out is a separate, explicit action.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Oldest decisions drop off once the undo stack exceeds this.
const MAX_HISTORY: usize = 256;

/// Review decision for one image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CullDecision {
    #[default]
    Pending,
    Keep,
    Reject,
}

/// Decision totals over the entries currently in the folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CullCounts {
    pub total: usize,
    pub keep: usize,
    pub reject: usize,
    pub pending: usize,
}

impl CullCounts {
    /// Images that were explicitly marked keep or reject.
    pub fn marked(&self) -> usize {
        self.keep + self.reject
    }
}

#[derive(Debug)]
struct HistoryEntry {
    path: PathBuf,
    previous: CullDecision,
}

/// Per-window culling state. Marks are keyed by absolute file path and kept
/// only for the current session.
#[derive(Debug, Default)]
pub struct CullingSession {
    decisions: HashMap<PathBuf, CullDecision>,
    history: Vec<HistoryEntry>,
    revision: u64,
}

impl CullingSession {
    pub fn decision(&self, path: &Path) -> CullDecision {
        self.decisions
            .get(path)
            .copied()
            .unwrap_or(CullDecision::Pending)
    }

    /// Set the decision for `path`; returns whether it changed.
    pub fn mark(&mut self, path: &Path, decision: CullDecision) -> bool {
        let previous = self.decision(path);
        if previous == decision {
            return false;
        }
        self.history.push(HistoryEntry {
            path: path.to_path_buf(),
            previous,
        });
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
        }
        match decision {
            CullDecision::Pending => {
                self.decisions.remove(path);
            }
            other => {
                self.decisions.insert(path.to_path_buf(), other);
            }
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Clear the mark on `path`; returns whether it changed.
    pub fn clear(&mut self, path: &Path) -> bool {
        self.mark(path, CullDecision::Pending)
    }

    /// Undo the latest mark/clear change and return the affected path with the
    /// decision that was restored.
    pub fn undo(&mut self) -> Option<(PathBuf, CullDecision)> {
        let entry = self.history.pop()?;
        match entry.previous {
            CullDecision::Pending => {
                self.decisions.remove(&entry.path);
            }
            other => {
                self.decisions.insert(entry.path.clone(), other);
            }
        }
        self.revision = self.revision.wrapping_add(1);
        Some((entry.path, entry.previous))
    }

    pub fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }

    pub fn clear_all(&mut self) {
        self.decisions.clear();
        self.history.clear();
        self.revision = self.revision.wrapping_add(1);
    }

    /// Bumped on every change; lets views rebuild grouped lists only when
    /// decisions actually changed.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Decision totals over `entries`. Marked paths that are no longer in the
    /// folder are ignored, so stale marks cannot inflate the summary.
    pub fn counts_for(&self, entries: &[PathBuf]) -> CullCounts {
        let mut counts = CullCounts {
            total: entries.len(),
            ..Default::default()
        };
        for entry in entries {
            match self.decision(entry) {
                CullDecision::Keep => counts.keep += 1,
                CullDecision::Reject => counts.reject += 1,
                CullDecision::Pending => counts.pending += 1,
            }
        }
        counts
    }

    /// Rejected entries in folder order.
    pub fn rejected(&self, entries: &[PathBuf]) -> Vec<PathBuf> {
        entries
            .iter()
            .filter(|entry| self.decision(entry) == CullDecision::Reject)
            .cloned()
            .collect()
    }

    /// Kept entries in folder order.
    pub fn kept(&self, entries: &[PathBuf]) -> Vec<PathBuf> {
        entries
            .iter()
            .filter(|entry| self.decision(entry) == CullDecision::Keep)
            .cloned()
            .collect()
    }

    /// First pending entry after `current`, wrapping around the folder.
    /// When `current` is absent or not in `entries`, starts at the first entry.
    pub fn next_pending(&self, entries: &[PathBuf], current: Option<&Path>) -> Option<usize> {
        let len = entries.len();
        if len == 0 {
            return None;
        }
        let start = current
            .and_then(|path| entries.iter().position(|entry| entry == path))
            .map(|index| (index + 1) % len)
            .unwrap_or(0);
        for step in 0..len {
            let index = (start + step) % len;
            if self.decision(&entries[index]) == CullDecision::Pending {
                return Some(index);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(name: &str) -> PathBuf {
        PathBuf::from(name)
    }

    #[test]
    fn marking_clearing_and_undo_restore_prior_state() {
        let mut session = CullingSession::default();
        let a = path("a.jpg");
        assert_eq!(session.decision(&a), CullDecision::Pending);
        assert!(session.mark(&a, CullDecision::Keep));
        assert!(!session.mark(&a, CullDecision::Keep));
        assert_eq!(session.decision(&a), CullDecision::Keep);

        assert!(session.mark(&a, CullDecision::Reject));
        assert_eq!(session.decision(&a), CullDecision::Reject);

        // Undo restores Keep, then Pending, then has nothing left.
        assert_eq!(session.undo(), Some((a.clone(), CullDecision::Keep)));
        assert_eq!(session.decision(&a), CullDecision::Keep);
        assert_eq!(session.undo(), Some((a.clone(), CullDecision::Pending)));
        assert_eq!(session.decision(&a), CullDecision::Pending);
        assert_eq!(session.undo(), None);

        // Clearing a marked file is undoable too.
        session.mark(&a, CullDecision::Reject);
        assert!(session.clear(&a));
        assert_eq!(session.decision(&a), CullDecision::Pending);
        assert_eq!(session.undo(), Some((a.clone(), CullDecision::Reject)));
        assert!(session.can_undo());
        assert_eq!(session.undo(), Some((a, CullDecision::Pending)));
        assert!(!session.can_undo());
    }

    #[test]
    fn counts_ignore_stale_marks_outside_the_folder() {
        let mut session = CullingSession::default();
        let a = path("a.jpg");
        let b = path("b.jpg");
        let gone = path("gone.jpg");
        session.mark(&a, CullDecision::Keep);
        session.mark(&b, CullDecision::Reject);
        session.mark(&gone, CullDecision::Reject);

        let entries = vec![a.clone(), b.clone(), path("c.jpg")];
        let counts = session.counts_for(&entries);
        assert_eq!(counts.total, 3);
        assert_eq!(counts.keep, 1);
        assert_eq!(counts.reject, 1);
        assert_eq!(counts.pending, 1);
        assert_eq!(counts.marked(), 2);
        assert_eq!(session.rejected(&entries), vec![path("b.jpg")]);
        assert_eq!(session.kept(&entries), vec![a.clone()]);

        // Reordering the folder keeps every decision attached to its file.
        let reordered = vec![path("c.jpg"), b, a];
        let counts = session.counts_for(&reordered);
        assert_eq!((counts.keep, counts.reject, counts.pending), (1, 1, 1));
        assert_eq!(session.rejected(&reordered), vec![path("b.jpg")]);
        assert_eq!(session.kept(&reordered), vec![path("a.jpg")]);
    }

    #[test]
    fn next_pending_skips_marked_entries_and_wraps() {
        let entries = vec![path("a"), path("b"), path("c"), path("d")];
        let mut session = CullingSession::default();
        session.mark(&entries[0], CullDecision::Keep);
        session.mark(&entries[2], CullDecision::Reject);

        // From a (marked) -> b is pending.
        assert_eq!(session.next_pending(&entries, Some(&entries[0])), Some(1));
        // From b (still pending) -> c is marked, d is pending.
        assert_eq!(session.next_pending(&entries, Some(&entries[1])), Some(3));
        // From d -> wraps to b, skipping a/c.
        assert_eq!(session.next_pending(&entries, Some(&entries[3])), Some(1));
        // Mark the rest -> no pending entries left (the start entry included).
        session.mark(&entries[1], CullDecision::Keep);
        session.mark(&entries[3], CullDecision::Keep);
        assert_eq!(session.next_pending(&entries, Some(&entries[0])), None);
        // Unknown current falls back to scanning from the first entry.
        session.clear(&entries[1]);
        assert_eq!(
            session.next_pending(&entries, Some(Path::new("x"))),
            Some(1)
        );
        assert_eq!(session.next_pending(&[], None), None);
    }
}
