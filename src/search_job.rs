//! One worker, one replaceable request and one coalescing update mailbox.
#![allow(dead_code)] // Consumed by the native search UI in the next handoff.
use crate::{
    app_controller::Controller,
    context::{Cancellation, RelativeKey},
    search::{self, Progress, Query, Request, Results, Revision, Sort},
};
use std::{
    collections::BTreeSet,
    io,
    sync::{Arc, Condvar, Mutex},
    thread,
};

#[derive(Default)]
struct Slot {
    revision: Option<Revision>,
    pending: Option<(Request, Cancellation)>,
    active: Option<Cancellation>,
    progress: Progress,
    result: Option<Results>,
    closed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Add,
    Remove,
    Toggle,
    Replace,
}

pub(crate) enum Target<'a> {
    /// Includes offscreen rows and explicitly omits excluded/nonselectable rows.
    AllAdmitted,
    Chosen(&'a BTreeSet<RelativeKey>),
}

pub(crate) struct SearchJob {
    mailbox: Arc<(Mutex<Slot>, Condvar)>,
    sequence: u64,
    current: Option<Revision>,
    query: Option<Query>,
    progress: Progress,
    results: Option<Results>,
    sort: Sort,
}

impl SearchJob {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> io::Result<Self> {
        let mailbox = Arc::new((Mutex::new(Slot::default()), Condvar::new()));
        let worker = Arc::clone(&mailbox);
        thread::Builder::new()
            .name("cfw-search".into())
            .spawn(move || work(&worker, wake.as_ref()))?;
        Ok(Self {
            mailbox,
            sequence: 0,
            current: None,
            query: None,
            progress: Progress::default(),
            results: None,
            sort: Sort::default(),
        })
    }

    /// Clear immediately when editing an input; the UI may debounce submission.
    pub fn clear(&mut self) {
        self.current = None;
        self.query = None;
        self.results = None;
        self.progress = Progress::default();
        let mut slot = self.mailbox.0.lock().unwrap();
        slot.revision = None;
        slot.pending = None;
        slot.result = None;
        if let Some(cancel) = &slot.active {
            cancel.cancel();
        }
    }

    /// Empty input clears search. Invalid input returns an inline error.
    pub fn submit(&mut self, controller: &Controller, query: Query) -> Result<bool, String> {
        self.clear();
        self.start(controller, query, None)
    }

    /// A separate bounded search, not an unverified merge into the old result.
    pub fn retry_file(&mut self, controller: &Controller, key: &RelativeKey) -> Result<(), String> {
        let can_retry = self
            .results(controller)
            .is_some_and(|result| !result.single_file_retry);
        if !can_retry {
            return Err(
                "A current full-query search result is required before retrying one file.".into(),
            );
        }
        let query = self.query.clone().ok_or("No active search query.")?;
        self.start(controller, query, Some(key)).map(|_| ())
    }

    fn start(
        &mut self,
        controller: &Controller,
        query: Query,
        retry: Option<&RelativeKey>,
    ) -> Result<bool, String> {
        let Some(matcher) = query.compile()? else {
            return Ok(false);
        };
        self.sequence = self.sequence.saturating_add(1);
        let request = controller.search_request(&query, matcher, self.sequence, retry)?;
        if retry.is_some() {
            request.validate_retry()?;
        }
        let revision = request.revision;
        let progress = Progress {
            candidates: request.entries.len(),
            ..Progress::default()
        };
        let mut slot = self.mailbox.0.lock().unwrap();
        if let Some(cancel) = &slot.active {
            cancel.cancel();
        }
        slot.revision = Some(revision);
        slot.progress = progress;
        slot.pending = Some((request, Cancellation::default()));
        slot.result = None;
        self.mailbox.1.notify_one();
        self.current = Some(revision);
        self.query = Some(query);
        self.progress = progress;
        self.results = None;
        Ok(true)
    }

    /// Keep the current revision so an interrupted result can be inspected.
    pub fn cancel(&self) {
        let slot = self.mailbox.0.lock().unwrap();
        if let Some(cancel) = &slot.active {
            cancel.cancel();
        }
        if let Some((_, cancel)) = &slot.pending {
            cancel.cancel();
        }
    }

    /// Returns whether a formerly active query became stale. Resubmit after
    /// discovery settles, or after a selection-dependent result is edited.
    pub fn poll(&mut self, controller: &Controller) -> bool {
        let Some(revision) = self.current else {
            return false;
        };
        if !controller.search_revision_current(revision) {
            self.clear();
            return true;
        }
        let mut slot = self.mailbox.0.lock().unwrap();
        self.progress = slot.progress;
        let finished = slot
            .result
            .take()
            .filter(|result| result.revision == revision);
        drop(slot);
        if let Some(mut finished) = finished {
            finished.sort(self.sort);
            self.results = Some(finished);
        }
        false
    }

    pub fn running(&self) -> bool {
        self.current.is_some() && self.results.is_none()
    }

    pub fn progress(&self) -> Progress {
        self.progress
    }

    pub fn results(&self, controller: &Controller) -> Option<&Results> {
        self.results.as_ref().filter(|result| {
            self.current == Some(result.revision)
                && controller.search_revision_current(result.revision)
        })
    }

    pub fn set_sort(&mut self, sort: Sort) {
        self.sort = sort;
        if let Some(result) = &mut self.results {
            result.sort(sort);
        }
    }

    pub fn apply(
        &self,
        controller: &mut Controller,
        action: Action,
        target: Target<'_>,
    ) -> Result<usize, &'static str> {
        self.apply_coverage(controller, action, target, None, false)
    }

    pub fn apply_coverage(
        &self,
        controller: &mut Controller,
        action: Action,
        target: Target<'_>,
        radius: Option<usize>,
        rebuild: bool,
    ) -> Result<usize, &'static str> {
        let result = self
            .results(controller)
            .ok_or("Search results are not ready or are stale.")?;
        controller.apply_search_result(result, action, target, radius, rebuild)
    }

    /// Resolve an admitted result to the native key and fingerprint-bound line.
    pub fn preview_target(
        &self,
        controller: &Controller,
        key: &RelativeKey,
        occurrence: Option<usize>,
    ) -> Option<(RelativeKey, Option<crate::preview_job::SearchLine>)> {
        let row = self
            .results(controller)?
            .rows
            .iter()
            .find(|row| &row.key == key && row.admitted)?;
        let hit = match occurrence {
            Some(index) => row
                .occurrences
                .get(index)?
                .line
                .zip(row.fingerprint)
                .map(|(line, digest)| crate::preview_job::SearchLine { line, digest }),
            None => None,
        };
        Some((row.key.clone(), hit))
    }
}

impl Drop for SearchJob {
    fn drop(&mut self) {
        self.clear();
        self.mailbox.0.lock().unwrap().closed = true;
        self.mailbox.1.notify_one();
    }
}

fn work(mailbox: &(Mutex<Slot>, Condvar), wake: &(dyn Fn() + Sync)) {
    loop {
        let (request, cancel) = {
            let slot = mailbox.0.lock().unwrap();
            let mut slot = mailbox
                .1
                .wait_while(slot, |slot| !slot.closed && slot.pending.is_none())
                .unwrap();
            if slot.closed {
                return;
            }
            let (request, cancel) = slot.pending.take().unwrap();
            slot.active = Some(cancel.clone());
            (request, cancel)
        };
        let revision = request.revision;
        let result = search::run(request, &cancel, |progress| {
            let mut slot = mailbox.0.lock().unwrap();
            if slot.revision == Some(revision) {
                slot.progress = progress;
                drop(slot);
                wake();
            }
        });
        let mut slot = mailbox.0.lock().unwrap();
        slot.active = None;
        if slot.revision == Some(revision) {
            slot.progress = result.progress;
            slot.result = Some(result);
            drop(slot);
            wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::tests::write,
        preferences::Preferences,
        search::{Scope, Skip},
    };
    use std::{path::Path, sync::mpsc, time::Duration};

    const TIMEOUT: Duration = Duration::from_secs(10);

    fn key(name: &str) -> RelativeKey {
        RelativeKey::new(Path::new(name)).unwrap()
    }

    fn query(text: &str) -> Query {
        Query {
            text: text.into(),
            ..Query::default()
        }
    }

    struct Fixture {
        dir: tempfile::TempDir,
        app: Controller,
        wake: mpsc::Receiver<()>,
        send: mpsc::Sender<()>,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let (send, wake) = mpsc::channel();
            let notify = send.clone();
            let app = Controller::new(
                dir.path().to_owned(),
                Preferences::default(),
                Arc::new(move || {
                    let _ = notify.send(());
                }),
            )
            .unwrap();
            write(dir.path(), "repo/a.rs", "first\ncommon");
            write(dir.path(), "repo/b.unknown", "second\r\ncommon");
            write(dir.path(), "repo/c.rs", "independent");
            write(dir.path(), "other/a.rs", "different");
            let mut this = Self {
                dir,
                app,
                wake,
                send,
            };
            this.load("repo");
            this
        }

        fn load(&mut self, path: &str) {
            let output = self.dir.path().join("output.txt");
            self.app.load(self.dir.path().join(path), &output);
            loop {
                self.app.poll(&output);
                if !self.app.is_scanning() {
                    break;
                }
                self.wake.recv_timeout(TIMEOUT).unwrap();
            }
            assert!(self.app.discovery_complete(), "{}", self.app.scan_status);
        }

        fn job(&self) -> SearchJob {
            let wake = self.send.clone();
            SearchJob::new(Arc::new(move || {
                let _ = wake.send(());
            }))
            .unwrap()
        }

        fn wait(&self, job: &mut SearchJob) {
            loop {
                assert!(!job.poll(&self.app));
                if !job.running() {
                    break;
                }
                self.wake.recv_timeout(TIMEOUT).unwrap();
            }
        }
    }

    #[test]
    fn searches_accumulate_then_replace_exactly_without_mutating_selection_on_query_edit() {
        let mut f = Fixture::new();
        f.app.set_group(Some(vec![]));
        let mut job = f.job();
        let (a, b) = (key("a.rs"), key("b.unknown"));
        for (text, file) in [("first", &a), ("second", &b)] {
            let original = f.app.selected_keys().clone();
            job.submit(&f.app, query(text)).unwrap();
            f.wait(&mut job);
            assert_eq!(f.app.selected_keys(), &original);
            assert_eq!(
                job.preview_target(&f.app, file, Some(0)),
                Some((
                    file.clone(),
                    Some(crate::preview_job::SearchLine {
                        line: 1,
                        digest: crate::publication::fingerprint(
                            std::fs::read(f.dir.path().join("repo").join(file.as_path()))
                                .unwrap()
                                .as_slice()
                        )
                        .unwrap(),
                    })
                ))
            );
            assert_eq!(
                job.apply(&mut f.app, Action::Add, Target::AllAdmitted),
                Ok(1)
            );
            assert_eq!(f.app.search_choice(file).unwrap().1, true);
        }
        assert_eq!(
            f.app.selected_keys(),
            &BTreeSet::from([a.clone(), b.clone()])
        );
        assert_eq!(
            job.apply(
                &mut f.app,
                Action::Toggle,
                Target::Chosen(&BTreeSet::from([b.clone()]))
            ),
            Ok(1)
        );
        assert!(!f.app.selected(&b));
        assert_eq!(
            job.apply(&mut f.app, Action::Replace, Target::AllAdmitted),
            Ok(1)
        );
        assert_eq!(f.app.selected_keys(), &BTreeSet::from([b.clone()]));
        assert!(f.app.search_choice(&a).is_none());
        assert_eq!(
            job.apply(&mut f.app, Action::Remove, Target::AllAdmitted),
            Ok(1)
        );
        assert!(f.app.selected_keys().is_empty());
        assert!(!f.app.search_choice(&b).unwrap().1);
        f.app.choose(b.clone(), true);
        assert!(f.app.search_choice(&b).is_none());
        assert!(!job.submit(&f.app, query("  ")).unwrap());
        assert_eq!(f.app.selected_keys(), &BTreeSet::from([b]));
    }

    #[test]
    fn selected_scope_revision_root_switch_and_atomic_invalid_choice() {
        let mut f = Fixture::new();
        let mut job = f.job();
        let a = key("a.rs");
        f.app.choose(a.clone(), true);
        let mut selected = query("common");
        selected.scope = Scope::Selected;
        job.submit(&f.app, selected).unwrap();
        f.wait(&mut job);
        assert_eq!(job.results(&f.app).unwrap().rows.len(), 1);
        let old = f.app.selected_keys().clone();
        let invalid = BTreeSet::from([a.clone(), key("not-a-result")]);
        assert!(job
            .apply(&mut f.app, Action::Remove, Target::Chosen(&invalid))
            .is_err());
        assert_eq!(f.app.selected_keys(), &old);
        f.app.choose(a, false);
        assert!(job
            .apply(&mut f.app, Action::Replace, Target::AllAdmitted)
            .is_err());
        assert!(job.poll(&f.app));
        job.submit(&f.app, query("common")).unwrap();
        f.wait(&mut job);
        assert_eq!(job.results(&f.app).unwrap().rows.len(), 2);
        f.load("other");
        assert!(job.results(&f.app).is_none());
        assert!(job.poll(&f.app));
    }

    #[test]
    fn partial_results_do_not_replace_and_single_retry_does_not_become_full_result() {
        let mut f = Fixture::new();
        write(
            f.dir.path(),
            "repo/big.txt",
            &format!("first\n{}", "padding\n".repeat(search::FILE_LIMIT / 8 + 1)),
        );
        f.load("repo");
        let mut job = f.job();
        job.submit(&f.app, query("first")).unwrap();
        f.wait(&mut job);
        assert!(!job.results(&f.app).unwrap().complete());
        assert!(job
            .apply(&mut f.app, Action::Replace, Target::AllAdmitted)
            .is_err());
        let big = key("big.txt");
        job.retry_file(&f.app, &big).unwrap();
        f.wait(&mut job);
        assert_eq!(job.results(&f.app).unwrap().rows[0].key, big);
        assert!(job
            .apply(&mut f.app, Action::Replace, Target::AllAdmitted)
            .is_err());
        assert_eq!(
            job.apply(&mut f.app, Action::Add, Target::AllAdmitted),
            Ok(1)
        );
        assert!(f.app.selected(&big));
    }

    #[test]
    fn scoped_excluded_matches_do_not_admit_files_or_visit_pruned_descendants() {
        let mut f = Fixture::new();
        write(f.dir.path(), "repo/.gitignore", "*.secretdata\n");
        write(f.dir.path(), "repo/sub/visible.secretdata", "fixture hit");
        write(f.dir.path(), "repo/elsewhere.secretdata", "fixture hit");
        write(f.dir.path(), "repo/sub/.env", "fixture hit");
        write(
            f.dir.path(),
            "repo/sub/node_modules/hidden.txt",
            "fixture hit",
        );
        f.load("repo");
        let mut job = f.job();
        let mut q = query("fixture hit");
        job.submit(&f.app, q.clone()).unwrap();
        f.wait(&mut job);
        assert!(job.results(&f.app).unwrap().rows.is_empty());
        q.excluded = Some(search::Excluded::Subtree(key("sub")));
        job.submit(&f.app, q).unwrap();
        f.wait(&mut job);
        let result = job.results(&f.app).unwrap();
        let excluded = key("sub/visible.secretdata");
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0].key, excluded);
        assert!(!result.rows[0].admitted);
        assert!(!result.complete());
        assert!(result
            .diagnostics
            .iter()
            .any(|issue| issue.key == key("sub/node_modules") && issue.reason == Skip::Pruned));
        assert!(job
            .apply(
                &mut f.app,
                Action::Add,
                Target::Chosen(&BTreeSet::from([excluded.clone()]))
            )
            .is_err());
        assert!(!f.app.selectable_file(&excluded));
        assert!(!f.app.selected(&excluded));
    }

    #[test]
    fn two_search_adds_export_exact_whole_files_through_controller() {
        let mut f = Fixture::new();
        f.app.set_group(Some(vec![]));
        let mut job = f.job();
        for text in ["first", "second"] {
            job.submit(&f.app, query(text)).unwrap();
            f.wait(&mut job);
            assert_eq!(
                job.apply(&mut f.app, Action::Add, Target::AllAdmitted),
                Ok(1)
            );
        }
        let output = f.dir.path().join("output.txt");
        f.app.generate(output.clone(), String::new(), vec![], false);
        while f.app.export.is_some() {
            f.app.poll(&output);
            if f.app.export.is_some() {
                f.wake.recv_timeout(TIMEOUT).unwrap();
            }
        }
        let body = std::fs::read_to_string(output).unwrap();
        assert!(body.contains("<a.rs>\nfirst\ncommon\n</a.rs>"));
        assert!(body.contains("<b.unknown>\nsecond\r\ncommon\n</b.unknown>"));
        assert!(!body.contains("<c.rs>"));
        assert!(job.results(&f.app).is_none());
    }

    #[test]
    fn latest_request_wins_while_active_worker_is_deliberately_blocked() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let f = Fixture::new();
        let (entered, entered_rx) = mpsc::sync_channel(1);
        let (release, release_rx) = mpsc::sync_channel(1);
        let release_rx = Mutex::new(release_rx);
        let blocked = AtomicBool::new(false);
        let notify = f.send.clone();
        let mut job = SearchJob::new(Arc::new(move || {
            if !blocked.swap(true, Ordering::SeqCst) {
                let _ = entered.send(());
                let _ = release_rx.lock().unwrap().recv_timeout(TIMEOUT);
            }
            let _ = notify.send(());
        }))
        .unwrap();
        job.submit(&f.app, query("first")).unwrap();
        entered_rx.recv_timeout(TIMEOUT).unwrap();
        job.submit(&f.app, query("second")).unwrap();
        job.submit(&f.app, query("independent")).unwrap();
        assert!(job.running());
        assert!(job.results(&f.app).is_none());
        release.send(()).unwrap();
        f.wait(&mut job);
        let result = job.results(&f.app).unwrap();
        assert_eq!(result.revision.query, 3);
        assert_eq!(result.rows[0].key, key("c.rs"));
        assert!(result.complete());
    }
}
