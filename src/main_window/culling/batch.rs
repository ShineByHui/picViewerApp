//! Copy batch for culling: writes the kept images into a fresh `Kept`
//! subfolder of the reviewed directory, reporting progress and cancellation
//! back to the window.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::Context;

use super::state::*;
use crate::i18n::tf;
use crate::main_window::MainWindow;

enum BatchEvent {
    Progress {
        done: usize,
        failed: usize,
    },
    Finished {
        copied: usize,
        failed: usize,
        dest: PathBuf,
    },
}

impl MainWindow {
    /// Copy every kept image into a new subfolder of the current directory.
    /// Originals are never moved or modified; rejects stay where they are.
    pub(super) fn start_culling_copy(&mut self, cx: &mut Context<Self>) {
        self.start_culling_copy_with(true, cx);
    }

    pub(in crate::main_window) fn start_culling_copy_with(
        &mut self,
        reveal: bool,
        cx: &mut Context<Self>,
    ) {
        if self.culling.batch.is_some() {
            return;
        }
        let paths = self.culling.session.kept(&self.culling_entries());
        if paths.is_empty() {
            return;
        }
        let dir = self.culling.dir.clone().or_else(|| {
            self.session
                .folder
                .as_ref()
                .map(|folder| folder.dir.clone())
        });
        let Some(dir) = dir else {
            return;
        };
        let dest = unique_kept_dir(&dir);
        let total = paths.len();
        // Tests drive this path through the summary's Enter key as well; the
        // reveal would pop a real Explorer/Finder window on every test run, so
        // automated runs keep the files but skip opening the file manager.
        let reveal = reveal && !cx.background_executor().is_test();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_job = cancel.clone();
        self.culling.batch = Some(CullingBatch {
            total,
            done: 0,
            failed: 0,
            dest: dest.clone(),
            cancel,
        });
        self.culling.summary_open = false;
        cx.notify();
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<BatchEvent>();
            let job = cx.background_executor().spawn(async move {
                if let Err(error) = std::fs::create_dir_all(&dest) {
                    crate::log_warn!("culling: could not create {}: {error}", dest.display());
                    let _ = tx.unbounded_send(BatchEvent::Finished {
                        copied: 0,
                        failed: paths.len(),
                        dest,
                    });
                    return;
                }
                // Show the destination before copying starts so the files can
                // be watched appearing in the system file manager.
                if reveal && let Err(error) = crate::platform::current().open_directory(&dest) {
                    crate::log_warn!(
                        "culling: could not open {} in the file manager: {error}",
                        dest.display()
                    );
                }
                let mut copied = 0usize;
                let mut failed = 0usize;
                for path in paths {
                    if cancel_job.load(Ordering::Relaxed) {
                        break;
                    }
                    let Some(name) = path.file_name() else {
                        failed += 1;
                        continue;
                    };
                    let target = dest.join(name);
                    if let Err(error) = std::fs::copy(&path, &target) {
                        failed += 1;
                        crate::log_warn!("culling: could not copy {}: {error}", path.display());
                    } else {
                        // Carry over what a byte copy does not: ACLs and
                        // extended attributes on Unix, then the source's
                        // access/modification/creation times. Only reads
                        // the source.
                        crate::exporter::copy_file_metadata(&path, &target);
                        match std::fs::metadata(&path) {
                            Ok(meta) => {
                                if let Ok(modified) = meta.modified()
                                    && let Err(error) = crate::platform::current().set_file_times(
                                        &target,
                                        meta.accessed().ok(),
                                        modified,
                                        meta.created().ok(),
                                    )
                                {
                                    crate::log_warn!(
                                        "culling: could not set times on {}: {error}",
                                        target.display()
                                    );
                                }
                            }
                            Err(error) => crate::log_warn!(
                                "culling: could not read metadata of {}: {error}",
                                path.display()
                            ),
                        }
                        copied += 1;
                    }
                    let _ = tx.unbounded_send(BatchEvent::Progress {
                        done: copied + failed,
                        failed,
                    });
                }
                let _ = tx.unbounded_send(BatchEvent::Finished {
                    copied,
                    failed,
                    dest,
                });
            });
            while let Some(event) = rx.next().await {
                let keep_going = this
                    .update(cx, |this, cx| match event {
                        BatchEvent::Progress { done, failed } => {
                            if let Some(batch) = this.culling.batch.as_mut() {
                                batch.done = done;
                                batch.failed = failed;
                            }
                            cx.notify();
                            true
                        }
                        BatchEvent::Finished {
                            copied,
                            failed,
                            dest,
                        } => {
                            this.finish_culling_copy(copied, failed, dest, cx);
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
            let _ = job.await;
        })
        .detach();
    }

    pub(super) fn request_cancel_culling_batch(&mut self, cx: &mut Context<Self>) {
        if let Some(batch) = self.culling.batch.as_ref() {
            batch.cancel.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    fn finish_culling_copy(
        &mut self,
        copied: usize,
        failed: usize,
        dest: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let (total, cancel_requested) = self
            .culling
            .batch
            .as_ref()
            .map(|batch| (batch.total, batch.cancel.load(Ordering::Relaxed)))
            .unwrap_or((copied + failed, false));
        self.culling.batch = None;
        let folder = dest
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        // A cancel request that arrives after the last image was processed is
        // just a completed copy; only an early stop is reported as cancelled.
        let cancelled = cancel_requested && copied + failed < total;
        let message = if cancelled {
            Some(tf(
                "Copy cancelled: copied {} of {} images to {}",
                &[&copied.to_string(), &total.to_string(), &folder],
            ))
        } else if failed > 0 {
            Some(tf(
                "Copied {} images to {}, {} failed",
                &[&copied.to_string(), &folder, &failed.to_string()],
            ))
        } else if copied > 0 {
            Some(tf(
                "Copied {} images to {}",
                &[&copied.to_string(), &folder],
            ))
        } else {
            None
        };
        if let Some(message) = message {
            self.show_toast(message, cx);
        }
        cx.notify();
    }
}
