//! Single worker, a latest-only request mailbox and a bounded event queue.
#![allow(dead_code)]

use crate::catalog::{scan, Operation, Outcome, Revision, ScanEvent, ScanRequest, ScanUpdate};
use crate::context::Cancellation;
use crate::detection::DetectionReport;
use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

const QUEUE_LIMIT: usize = 8;
const DRAIN_LIMIT: usize = 4;
type Hook = dyn Fn(Operation, &Path) + Send + Sync;

#[derive(Default)]
struct State {
    revision: Option<Revision>,
    pending: Option<ScanRequest>,
    active: Option<Cancellation>,
    events: VecDeque<ScanEvent>,
    terminal: Option<ScanEvent>,
    shutdown: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

pub(crate) struct CatalogJob {
    shared: Arc<Shared>,
}

impl CatalogJob {
    /// Wake must be quick and non-panicking (for example egui request_repaint).
    /// Invoked on the worker, without holding the mailbox mutex.
    pub fn new(wake: impl Fn() + Send + 'static) -> io::Result<Self> {
        Self::start(wake, Arc::new(|_, _| {}))
    }

    #[cfg(test)]
    pub(crate) fn with_hook_for_test(
        wake: impl Fn() + Send + 'static,
        hook: impl Fn(Operation, &Path) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::start(wake, Arc::new(hook))
    }

    fn start(wake: impl Fn() + Send + 'static, hook: Arc<Hook>) -> io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        thread::Builder::new()
            .name("context-catalog".into())
            .spawn(move || run(&worker, &wake, &*hook))?;
        Ok(Self { shared })
    }

    /// Strictly increasing revisions. Never waits for I/O or event capacity.
    pub fn submit(&self, request: ScanRequest) -> bool {
        let mut state = self.shared.state.lock().unwrap();
        if state.shutdown || state.revision.is_some_and(|r| r >= request.revision) {
            return false;
        }
        if let Some(active) = state.active.take() {
            active.cancel();
        }
        state.revision = Some(request.revision);
        let old = state.pending.replace(request);
        state.events.clear();
        state.terminal = None;
        self.shared.changed.notify_all();
        drop(state);
        drop(old);
        true
    }

    /// Cancels this revision only. The caller should repaint after cancel.
    /// Already queued progress is retained; the terminal has a reserved slot.
    pub fn cancel(&self, revision: Revision) -> bool {
        let mut state = self.shared.state.lock().unwrap();
        if state.revision != Some(revision) || state.shutdown {
            return false;
        }
        let pending = state.pending.take();
        if pending.is_some() {
            state.terminal = Some(ScanEvent {
                revision,
                update: ScanUpdate::Finished {
                    outcome: Outcome::Cancelled,
                    counts: Default::default(),
                    detection: DetectionReport::default(),
                },
            });
        } else if let Some(active) = &state.active {
            active.cancel();
        } else {
            return false;
        }
        self.shared.changed.notify_all();
        drop(state);
        drop(pending);
        true
    }

    /// Bounded per-frame drain. The second result indicates another repaint is
    /// needed even if there is no subsequent worker wake.
    pub fn drain(&self, revision: Revision, max: usize) -> (Vec<ScanEvent>, bool) {
        let mut state = self.shared.state.lock().unwrap();
        if state.revision != Some(revision) {
            return (Vec::new(), false);
        }
        let mut events = Vec::new();
        for _ in 0..max.min(DRAIN_LIMIT) {
            match state.events.pop_front().or_else(|| state.terminal.take()) {
                Some(event) if event.revision == revision => events.push(event),
                Some(_) => continue,
                None => break,
            }
        }
        self.shared.changed.notify_all();
        (events, !state.events.is_empty() || state.terminal.is_some())
    }
}

impl Drop for CatalogJob {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock().unwrap();
        state.shutdown = true;
        if let Some(active) = state.active.take() {
            active.cancel();
        }
        let pending = state.pending.take();
        state.events.clear();
        state.terminal = None;
        self.shared.changed.notify_all();
        drop(state);
        drop(pending);
        // No join: synchronous filesystem I/O (e.g. offline network share)
        // cannot generally be interrupted. The sole worker exits once it returns.
    }
}

fn run(shared: &Shared, wake: &dyn Fn(), hook: &Hook) {
    loop {
        let (request, cancel) = {
            let mut state = shared.state.lock().unwrap();
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(request) = state.pending.take() {
                    let cancel = Cancellation::default();
                    state.active = Some(cancel.clone());
                    break (request, cancel);
                }
                state = shared.changed.wait(state).unwrap();
            }
        };
        let revision = request.revision;
        let mut emit = |update| {
            let mut state = shared.state.lock().unwrap();
            while state.events.len() == QUEUE_LIMIT
                && state.revision == Some(revision)
                && !state.shutdown
                && cancel.check().is_ok()
            {
                state = shared.changed.wait(state).unwrap();
            }
            if state.shutdown || state.revision != Some(revision) || cancel.check().is_err() {
                return false;
            }
            state.events.push_back(ScanEvent { revision, update });
            drop(state);
            wake();
            true
        };
        let mut update = scan(&request, &cancel, &mut emit, hook);
        let mut state = shared.state.lock().unwrap();
        if state.shutdown {
            return;
        }
        if state.revision == Some(revision) {
            if let ScanUpdate::Finished { outcome, .. } = &mut update {
                if cancel.check().is_err() {
                    *outcome = Outcome::Cancelled;
                }
            }
            state.active = None;
            state.terminal = Some(ScanEvent { revision, update });
            drop(state);
            wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::tests::{request, write};
    use crate::catalog::BATCH_SIZE;
    use crate::detection::{ManifestStatus, MAX_EVIDENCE};
    use std::sync::mpsc;
    use std::time::Duration;

    const DEADLINE: Duration = Duration::from_secs(20);

    #[test]
    fn incremental_batches_cancel_with_full_queue_and_bounded_drain() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..(BATCH_SIZE * (QUEUE_LIMIT + 2)) {
            write(dir.path(), &format!("source{i}.rs"), "source");
        }
        let (wake, woken) = mpsc::channel();
        let job = CatalogJob::new(move || {
            let _ = wake.send(());
        })
        .unwrap();
        assert!(job.submit(request(dir.path(), 1)));
        for _ in 0..QUEUE_LIMIT {
            woken.recv_timeout(DEADLINE).unwrap();
        }
        assert_eq!(job.shared.state.lock().unwrap().events.len(), QUEUE_LIMIT);
        assert!(job.cancel(1));
        woken.recv_timeout(DEADLINE).unwrap();
        let (first, more) = job.drain(1, usize::MAX);
        assert!(more);
        assert_eq!(first.len(), DRAIN_LIMIT);
        assert!(matches!(first[0].update, ScanUpdate::Validated(_)));
        assert!(
            matches!(&first[1].update, ScanUpdate::Batch { entries, .. } if entries.len() == BATCH_SIZE)
        );
        let (second, more) = job.drain(1, usize::MAX);
        assert!(more);
        assert_eq!(second.len(), DRAIN_LIMIT);
        let (last, more) = job.drain(1, usize::MAX);
        assert!(!more);
        let [ScanEvent {
            update:
                ScanUpdate::Finished {
                    outcome: Outcome::Cancelled,
                    detection,
                    counts,
                },
            revision: 1,
        }] = last.as_slice()
        else {
            panic!("missing cancelled terminal")
        };
        assert_eq!(detection.evidence.len(), MAX_EVIDENCE);
        assert_eq!(detection.recommended_files, counts.admitted_files);
        assert_eq!(
            detection.evidence.len() + detection.omitted_evidence,
            detection.recommended_files
        );
        assert!(!job.cancel(1));
    }

    #[test]
    fn completed_job_streams_manifest_status_and_caps_terminal_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let total = MAX_EVIDENCE + 5;
        for i in 0..total {
            write(dir.path(), &format!("p{i:03}/package.json"), "{}");
        }
        let (wake, woken) = mpsc::channel();
        let job = CatalogJob::new(move || {
            let _ = wake.send(());
        })
        .unwrap();
        assert!(job.submit(request(dir.path(), 1)));
        let mut manifests = 0;
        loop {
            woken.recv_timeout(DEADLINE).unwrap();
            let (events, _) = job.drain(1, 1);
            for event in events {
                match event.update {
                    ScanUpdate::Batch { entries, .. } => {
                        assert!(entries.len() <= BATCH_SIZE);
                        for row in entries {
                            if row.detection.manifest_status == Some(ManifestStatus::Parsed) {
                                assert!(!row.detection.recommendations.is_empty());
                                manifests += 1;
                            }
                        }
                    }
                    ScanUpdate::Finished {
                        detection, outcome, ..
                    } => {
                        assert_eq!(outcome, Outcome::Complete);
                        assert_eq!(manifests, total);
                        assert_eq!(
                            detection.manifest_counts.get(&ManifestStatus::Parsed),
                            Some(&total)
                        );
                        assert_eq!(detection.recommended_files, total);
                        assert_eq!(detection.evidence.len(), MAX_EVIDENCE);
                        assert!(detection.omitted_evidence >= total - MAX_EVIDENCE);
                        return;
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn latest_pending_request_wins_and_stale_terminal_never_survives() {
        let old = tempfile::tempdir().unwrap();
        let latest = tempfile::tempdir().unwrap();
        let old_path = old.path().canonicalize().unwrap();
        let (entered, blocked) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let resume = Mutex::new(resume);
        let (wake, woken) = mpsc::channel();
        let job = CatalogJob::start(
            move || {
                let _ = wake.send(());
            },
            Arc::new(move |operation, path| {
                if operation == Operation::Enumerate && path == old_path {
                    entered.send(()).unwrap();
                    resume.lock().unwrap().recv_timeout(DEADLINE).unwrap();
                }
            }),
        )
        .unwrap();
        assert!(job.submit(request(old.path(), 1)));
        blocked.recv_timeout(DEADLINE).unwrap();
        assert!(job.submit(request(&old.path().join("missing"), 2)));
        assert!(job.submit(request(latest.path(), 3)));
        assert!(!job.submit(request(old.path(), 2)));
        assert!(job.drain(1, usize::MAX).0.is_empty());
        assert!(job.drain(3, usize::MAX).0.is_empty());
        release.send(()).unwrap();
        // Old validation wake, new validation wake, new terminal wake.
        for _ in 0..3 {
            woken.recv_timeout(DEADLINE).unwrap();
        }
        let (events, more) = job.drain(3, usize::MAX);
        assert!(!more);
        assert!(matches!(events.as_slice(),
            [ScanEvent { revision: 3, update: ScanUpdate::Validated(root) },
             ScanEvent { revision: 3, update: ScanUpdate::Finished { outcome: Outcome::Complete, .. } }]
            if root.path == latest.path().canonicalize().unwrap()));
        // Also clear an already queued terminal before the next drain.
        assert!(job.submit(request(latest.path(), 4)));
        for _ in 0..2 {
            woken.recv_timeout(DEADLINE).unwrap();
        }
        assert!(job.submit(request(&latest.path().join("missing"), 5)));
        assert!(job.drain(4, DRAIN_LIMIT).0.is_empty());
        for _ in 0..2 {
            woken.recv_timeout(DEADLINE).unwrap();
        }
        assert!(matches!(
            job.drain(5, DRAIN_LIMIT).0.as_slice(),
            [
                ScanEvent {
                    revision: 5,
                    update: ScanUpdate::Rejected(_)
                },
                ScanEvent {
                    revision: 5,
                    update: ScanUpdate::Finished {
                        outcome: Outcome::Rejected,
                        ..
                    }
                }
            ]
        ));
    }

    #[test]
    fn drop_does_not_join_worker_blocked_in_io() {
        let dir = tempfile::tempdir().unwrap();
        let (entered, blocked) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let resume = Mutex::new(resume);
        let (wake, woken) = mpsc::channel();
        let job = CatalogJob::start(
            move || {
                let _ = wake.send(());
            },
            Arc::new(move |operation, _| {
                if operation == Operation::Enumerate {
                    entered.send(()).unwrap();
                    resume.lock().unwrap().recv_timeout(DEADLINE).unwrap();
                }
            }),
        )
        .unwrap();
        assert!(job.submit(request(dir.path(), 1)));
        blocked.recv_timeout(DEADLINE).unwrap();
        woken.recv_timeout(DEADLINE).unwrap();
        drop(job);
        release.send(()).unwrap();
        assert_eq!(
            woken.recv_timeout(DEADLINE),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}
