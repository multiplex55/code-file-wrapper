//! Persistent project, draft and result state. Catalog rows are not selection intent.
use crate::{
    app_job::{resolve_drop, DropInput, ExportJob, Job},
    catalog::{
        Counts, Entry, EntryKind, EntryState, Outcome, ResolvedRoot, Revision, ScanEvent,
        ScanRequest, ScanRoot, ScanUpdate,
    },
    catalog_job::CatalogJob,
    catalog_policy::CatalogPolicy,
    context::{Coverage, Detail, RelativeKey, Selection, SelectionPolicy},
    detection::DetectionReport,
    generation::{GenerationSummary, TagGenerationRequest},
    preferences::{same_path, Preferences},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) fn parse_path(text: &str) -> Option<PathBuf> {
    let text = text.trim();
    let unquoted = text
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| text.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(text);
    (!unquoted.is_empty()).then(|| PathBuf::from(unquoted))
}

fn candidate(path: PathBuf, cwd: &Path) -> ScanRoot {
    use std::path::Component;
    let mut base = cwd;
    let mut parts = path.components();
    while matches!(
        parts.clone().next(),
        Some(Component::ParentDir | Component::CurDir)
    ) {
        if parts.next() == Some(Component::ParentDir) {
            base = base.parent().unwrap_or(base);
        }
    }
    // Resolve leading dot components against launch CWD. Do not fold an
    // embedded `dir/..` through an unvalidated directory or symlink.
    let rest = parts.as_path();
    let path = if rest.as_os_str().is_empty() && !path.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        rest.to_owned()
    };
    ScanRoot::Candidate {
        path,
        base: base.to_owned(),
    }
}

struct Scan {
    revision: Revision,
    requested: Option<PathBuf>,
    only: Option<Vec<RelativeKey>>,
    drop_only: bool,
    validated: bool,
    cancelled: bool,
    output: PathBuf,
}

pub(crate) struct Saved {
    pub summary: GenerationSummary,
    pub draft: u64,
}

pub(crate) struct Controller {
    pub prefs: Preferences,
    pub cwd: PathBuf,
    pub root: Option<ResolvedRoot>,
    pub rows: Vec<Entry>,
    index: BTreeMap<RelativeKey, usize>,
    choices: BTreeMap<RelativeKey, bool>,
    selected: BTreeSet<RelativeKey>,
    inherit: bool,
    extensions: Option<Vec<String>>,
    catalog: CatalogJob,
    scan: Option<Scan>,
    revision: Revision,
    catalog_output: PathBuf,
    complete: bool,
    drop_job: Option<(Revision, Job<io::Result<DropInput>>)>,
    wake: Arc<dyn Fn() + Send + Sync>,
    pub counts: Counts,
    pub detection: DetectionReport,
    pub scan_status: String,
    pub input_error: Option<String>,
    pub unavailable: Vec<PathBuf>,
    pub export: Option<ExportJob>,
    export_id: u64,
    pub draft: u64,
    pub saved: Option<Saved>,
    pub export_status: String,
    artifacts: BTreeSet<PathBuf>,
    pub closing: bool,
}

impl Controller {
    pub fn new(
        cwd: PathBuf,
        prefs: Preferences,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        let notify = wake.clone();
        Ok(Self {
            prefs,
            cwd,
            root: None,
            rows: vec![],
            index: BTreeMap::new(),
            choices: BTreeMap::new(),
            selected: BTreeSet::new(),
            inherit: true,
            extensions: None,
            catalog: CatalogJob::new(move || notify())?,
            scan: None,
            revision: 0,
            catalog_output: PathBuf::new(),
            complete: false,
            drop_job: None,
            wake,
            counts: Counts::default(),
            detection: DetectionReport::default(),
            scan_status: "Load a project to discover files.".into(),
            input_error: None,
            unavailable: vec![],
            export: None,
            export_id: 0,
            draft: 0,
            saved: None,
            export_status: String::new(),
            artifacts: BTreeSet::new(),
            closing: false,
        })
    }

    pub fn changed(&mut self) {
        self.draft += 1;
    }

    pub fn is_scanning(&self) -> bool {
        self.scan.is_some()
    }

    fn submit(&mut self, root: ScanRoot, output: &Path, only: Option<Vec<RelativeKey>>) {
        self.revision += 1;
        if let Some((_, job)) = &self.drop_job {
            job.cancel.cancel();
        }
        let requested = match &root {
            ScanRoot::Candidate { path, .. } => Some(path.clone()),
            ScanRoot::Refresh(_) => None,
        };
        let mut artifacts: Vec<_> = self.artifacts.iter().cloned().collect();
        if !output.as_os_str().is_empty() {
            // Match legacy GUI/CLI: a relative destination is process-CWD relative,
            // whereas the catalog interprets relative artifact evidence as root-relative.
            artifacts.push(self.cwd.join(output));
        }
        let revision = self.revision;
        self.catalog.submit(ScanRequest {
            revision,
            root,
            artifacts,
            policy: CatalogPolicy::default(),
        });
        let drop_only = only.is_some();
        self.scan = Some(Scan {
            revision,
            requested,
            only,
            drop_only,
            validated: false,
            cancelled: false,
            output: output.to_owned(),
        });
        self.scan_status = "Validating project…".into();
        self.input_error = None;
    }

    pub fn load(&mut self, path: PathBuf, output: &Path) {
        if self.export.is_some() || self.closing {
            self.input_error = Some("Finish or cancel the export before loading a project.".into());
            return;
        }
        self.submit(candidate(path, &self.cwd), output, None);
    }

    pub fn refresh(&mut self, output: &Path) {
        if self.export.is_none() && !self.closing {
            if let Some(root) = self.root.clone() {
                self.submit(ScanRoot::Refresh(root), output, None);
            }
        }
    }

    pub fn destination_edited(&mut self, output: &Path) {
        if self.scan.is_none() && self.catalog_output != output {
            self.refresh(output);
        }
    }

    pub fn cancel_scan(&mut self) {
        if let Some(scan) = &mut self.scan {
            self.catalog.cancel(scan.revision);
            scan.cancelled = true;
            self.scan_status = "Cancelling discovery…".into();
        }
    }

    pub fn drop_paths(&mut self, paths: Vec<PathBuf>) {
        if self.drop_job.is_some() || self.export.is_some() || self.closing {
            self.input_error = Some("Finish the current operation before dropping paths.".into());
            return;
        }
        let active = self.root.clone();
        self.input_error = None;
        match Job::start(self.wake.clone(), move |cancel| {
            resolve_drop(paths, active.as_ref(), cancel)
        }) {
            Ok(job) => self.drop_job = Some((self.revision, job)),
            Err(err) => self.input_error = Some(err.to_string()),
        }
    }

    fn apply_drop(&mut self, drop: io::Result<DropInput>, output: &Path) {
        match drop {
            Err(err) => self.input_error = Some(format!("Drop rejected: {err}")),
            Ok(DropInput::Folder(path)) => self.load(path, output),
            Ok(DropInput::Files {
                root,
                keys,
                new_project: true,
            }) if self.root.is_none() => {
                self.submit(
                    ScanRoot::Candidate {
                        path: root,
                        base: self.cwd.clone(),
                    },
                    output,
                    Some(keys),
                );
            }
            Ok(DropInput::Files {
                root,
                keys,
                new_project: false,
            }) if self
                .root
                .as_ref()
                .is_some_and(|active| same_path(&root, &active.path)) =>
            {
                if !self.complete || self.is_scanning() {
                    self.input_error = Some("Wait for complete discovery before dropping files into the active project.".into());
                } else if let Some(key) = keys.iter().find(|key| !self.admitted(key)) {
                    self.input_error = Some(format!(
                        "Drop rejected: {} is not an eligible catalog file.",
                        key.as_path().display()
                    ));
                } else {
                    for key in keys {
                        self.choose(key, true);
                    }
                }
            }
            Ok(_) => {
                self.input_error =
                    Some("Drop no longer matches the active project; try again.".into())
            }
        }
    }

    /// Called once per frame; catalog worker bounds events and batch sizes.
    /// Returns a newly validated root for the path field and recent settings.
    pub fn poll(&mut self, output: &Path) -> Option<PathBuf> {
        if let Some(result) = self.export.as_ref().and_then(|job| job.work.poll()) {
            let job = self.export.take().unwrap();
            self.finish_export(job.id, job.draft, result.and_then(|r| r));
        }
        if self.closing {
            return None;
        }

        let mut loaded = None;
        if let Some(revision) = self.scan.as_ref().map(|scan| scan.revision) {
            let (events, more) = self.catalog.drain(revision, 4);
            for event in events {
                if let Some(path) = self.apply_event(event) {
                    loaded = Some(path);
                }
            }
            if more {
                (self.wake)();
            }
        }
        if let Some(result) = self.drop_job.as_ref().and_then(|(_, job)| job.poll()) {
            let (revision, _) = self.drop_job.take().unwrap();
            if revision == self.revision {
                self.apply_drop(result.and_then(|r| r), output);
            }
        }
        loaded
    }

    fn apply_event(&mut self, ScanEvent { revision, update }: ScanEvent) -> Option<PathBuf> {
        let scan = self
            .scan
            .as_mut()
            .filter(|scan| scan.revision == revision)?;
        if scan.cancelled && !matches!(&update, ScanUpdate::Finished { .. }) {
            return None;
        }
        match update {
            ScanUpdate::Validated(root) => {
                let candidate = scan.requested.is_some();
                scan.validated = true;
                let only = scan.only.take();
                let different = self.root.as_ref().is_none_or(|old| {
                    old.identity != root.identity || !same_path(&old.path, &root.path)
                });
                if different || only.is_some() {
                    self.choices.clear();
                    self.inherit = only.is_none();
                }
                if let Some(keys) = only {
                    self.choices.extend(keys.into_iter().map(|key| (key, true)));
                }
                self.rows.clear();
                self.index.clear();
                self.selected.clear();
                self.counts = Counts::default();
                self.detection = DetectionReport::default();
                self.complete = false;
                self.root = Some(root.clone());
                self.scan_status = "Discovering…".into();
                self.changed();
                if candidate {
                    self.unavailable.retain(|path| !same_path(path, &root.path));
                    self.prefs.remember(root.path.clone());
                    return Some(root.path);
                }
            }
            ScanUpdate::Rejected(error) => {
                self.input_error = Some(format!("Cannot {}: {:?}", error.operation, error.error));
                if let Some(path) = scan.requested.as_ref() {
                    if self.prefs.recent.iter().any(|p| same_path(p, path))
                        && !self.unavailable.iter().any(|p| same_path(p, path))
                    {
                        self.unavailable.push(path.clone());
                    }
                } else {
                    // Failed validation of the active root itself (as opposed
                    // to a bad replacement path) makes its old rows unusable.
                    self.complete = false;
                }
            }
            ScanUpdate::Batch {
                entries,
                counts,
                diagnostics,
            } if scan.validated => {
                self.counts = counts;
                if let Some(error) = diagnostics.last() {
                    self.scan_status = format!(
                        "Discovering… last issue: {} {:?} ({:?})",
                        error.operation,
                        error.key.as_ref().map(RelativeKey::as_path),
                        error.error
                    );
                }
                for entry in entries {
                    if self.effective(&entry) {
                        self.selected.insert(entry.key.clone());
                    }
                    self.index.insert(entry.key.clone(), self.rows.len());
                    self.rows.push(entry);
                }
            }
            ScanUpdate::Finished {
                outcome,
                counts,
                detection,
            } => {
                let scan = self.scan.take().unwrap();
                let outcome = if scan.cancelled {
                    Outcome::Cancelled
                } else {
                    outcome
                };
                if scan.validated {
                    self.counts = counts;
                    self.detection = detection;
                    self.complete = outcome == Outcome::Complete;
                    self.catalog_output = scan.output;
                }
                if scan.drop_only && outcome == Outcome::Complete {
                    let missed = self
                        .choices
                        .iter()
                        .filter(|(key, included)| **included && !self.admitted(key))
                        .count();
                    if missed > 0 {
                        self.input_error = Some(format!(
                            "{missed} dropped file(s) are not eligible and were not selected."
                        ));
                    }
                }
                self.scan_status = match outcome {
                    Outcome::Complete => {
                        let absent = self
                            .choices
                            .keys()
                            .filter(|key| !self.index.contains_key(*key))
                            .count();
                        let last_issue = self.scan_status.strip_prefix("Discovering… last issue: ");
                        format!(
                            "Discovery complete ({} issue(s), {absent} missing choice(s)){}",
                            counts.diagnostics,
                            last_issue.map_or_else(String::new, |issue| format!(" — {issue}"))
                        )
                    }
                    Outcome::Partial => format!(
                        "Discovery incomplete; refresh before generating. {}",
                        self.scan_status
                    ),
                    Outcome::Rejected if scan.requested.is_some() => {
                        "Load rejected; previous project retained.".into()
                    }
                    Outcome::Rejected => {
                        "Active project unavailable; load it again to continue.".into()
                    }
                    Outcome::Cancelled => "Discovery cancelled.".into(),
                };
            }
            _ => {}
        }
        None
    }

    fn effective(&self, entry: &Entry) -> bool {
        entry.kind == EntryKind::File
            && entry.state == EntryState::Admitted
            && self.choices.get(&entry.key).copied().unwrap_or_else(|| {
                self.inherit
                    && match &self.extensions {
                        None => !entry.detection.recommendations.is_empty(),
                        Some(extensions) => entry
                            .key
                            .as_path()
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| extensions.iter().any(|pattern| ext == pattern)),
                    }
            })
    }

    pub fn set_group(&mut self, extensions: Option<Vec<String>>) {
        self.extensions = extensions;
        self.selected = self
            .rows
            .iter()
            .filter(|entry| self.effective(entry))
            .map(|entry| entry.key.clone())
            .collect();
        self.changed();
    }

    pub fn selection_count(&self) -> usize {
        self.selected.len()
    }
    pub fn selected(&self, key: &RelativeKey) -> bool {
        self.selected.contains(key)
    }

    fn admitted(&self, key: &RelativeKey) -> bool {
        self.index.get(key).is_some_and(|i| {
            let entry = &self.rows[*i];
            entry.kind == EntryKind::File && entry.state == EntryState::Admitted
        })
    }

    pub fn choose(&mut self, key: RelativeKey, selected: bool) {
        if !self.admitted(&key) {
            return;
        }
        self.choices.insert(key.clone(), selected);
        if selected {
            self.selected.insert(key);
        } else {
            self.selected.remove(&key);
        }
        self.changed();
    }

    pub fn can_export(&self, output: &Path) -> bool {
        !self.closing
            && self.export.is_none()
            && self.scan.is_none()
            && self.drop_job.is_none()
            && self.complete
            && self.root.is_some()
            && !self.selected.is_empty()
            && !output.as_os_str().is_empty()
    }

    pub fn generate(
        &mut self,
        output: PathBuf,
        commands: String,
        preset_texts: Vec<String>,
        copy: bool,
    ) {
        if !self.can_export(&output) {
            return;
        }
        if self.catalog_output != output {
            self.refresh(&output);
            self.export_status =
                "Destination changed; review the refreshed selection and Generate again.".into();
            return;
        }
        let root = self.root.as_ref().unwrap();
        let request = TagGenerationRequest {
            root_dir: root.path.clone(),
            selection: SelectionPolicy::Explicit {
                default_detail: Detail::Full,
                files: self
                    .selected
                    .iter()
                    .map(|key| Selection {
                        key: key.clone(),
                        coverage: Coverage::Full,
                        detail: None,
                    })
                    .collect(),
            },
            output_path: output,
            additional_commands: commands,
            preset_texts,
            copy_to_clipboard: copy,
            open_after: false,
        };
        self.export_id += 1;
        match ExportJob::start(self.export_id, self.draft, root, request, self.wake.clone()) {
            Ok(job) => {
                self.export = Some(job);
                self.export_status = String::new();
            }
            Err(err) => self.export_status = format!("Cannot start export: {err}"),
        }
    }

    fn finish_export(&mut self, id: u64, draft: u64, result: io::Result<GenerationSummary>) {
        if id != self.export_id {
            return;
        }
        match result {
            Ok(summary) => {
                self.artifacts.insert(summary.output_path.clone());
                self.saved = Some(Saved { draft, summary });
                self.export_status = "Export saved.".into();
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                self.export_status = "Export cancelled.".into()
            }
            Err(err) => self.export_status = format!("Export failed: {err}"),
        }
    }

    pub fn close(&mut self) {
        self.closing = true;
        self.cancel_scan();
        self.drop_job = None;
        if let Some(job) = &self.export {
            job.work.cancel.cancel();
        }
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.close();
        if let Some(job) = &mut self.export {
            job.work.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, sync::mpsc, time::Duration};

    struct Fixture {
        _dir: tempfile::TempDir,
        wake: mpsc::Receiver<()>,
        app: Controller,
        root: PathBuf,
        output: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let cwd = dir.path().to_owned();
            let root = cwd.join("project space");
            fs::create_dir(&root).unwrap();
            fs::write(root.join("main.rs"), "fn first_synthetic() {}").unwrap();
            fs::write(root.join("sibling.rs"), "fn sibling_synthetic() {}").unwrap();
            let (send, wake) = mpsc::channel();
            let app = Controller::new(
                cwd.clone(),
                Preferences::default(),
                Arc::new(move || {
                    let _ = send.send(());
                }),
            )
            .unwrap();
            Self {
                _dir: dir,
                wake,
                app,
                root,
                output: cwd.join("out.txt"),
            }
        }

        fn settle(&mut self) {
            loop {
                self.app.poll(&self.output);
                if self.app.scan.is_none()
                    && self.app.drop_job.is_none()
                    && self.app.export.is_none()
                {
                    break;
                }
                self.wake
                    .recv_timeout(Duration::from_secs(10))
                    .expect("background job did not signal");
            }
        }

        fn load(&mut self) {
            let cwd = std::env::current_dir().unwrap();
            let path = parse_path("  \"project space\" \t").unwrap();
            self.app.load(path, &self.output);
            assert!(!self.app.can_export(&self.output));
            self.settle();
            assert_eq!(
                self.app.root.as_ref().unwrap().path,
                self.root.canonicalize().unwrap()
            );
            assert_eq!(std::env::current_dir().unwrap(), cwd);
            assert!(!self.output.exists());
        }
    }

    fn key(path: &str) -> RelativeKey {
        RelativeKey::new(Path::new(path)).unwrap()
    }

    #[test]
    fn repeat_exact_export_then_failure_keeps_last_artifact() {
        let mut f = Fixture::new();
        f.load();
        f.app.choose(key("sibling.rs"), false);
        assert!(f.app.selected(&key("main.rs")));
        f.app.generate(
            f.output.clone(),
            "manual".into(),
            vec!["one unique preset".into()],
            false,
        );
        assert!(f.app.export.is_some());
        f.settle();
        let first = fs::read_to_string(&f.output).unwrap();
        assert!(first.contains("first_synthetic") && !first.contains("sibling_synthetic"));
        assert_eq!(first.matches("one unique preset").count(), 1);
        assert_eq!(
            f.app.saved.as_ref().unwrap().summary.output_path,
            f.output.canonicalize().unwrap()
        );
        fs::write(f.root.join("main.rs"), "fn second_synthetic() {}").unwrap();
        f.app.refresh(&f.output);
        f.settle();
        assert!(!f.app.selected(&key("sibling.rs")));
        f.app.generate(
            f.output.clone(),
            "manual".into(),
            vec!["one unique preset".into()],
            false,
        );
        f.settle();
        let second = fs::read_to_string(&f.output).unwrap();
        assert!(second.contains("second_synthetic") && !second.contains("first_synthetic"));
        assert_eq!(second.matches("one unique preset").count(), 1);
        let saved = f.app.saved.as_ref().unwrap().summary.clone();
        fs::remove_file(f.root.join("main.rs")).unwrap();
        f.app
            .generate(f.output.clone(), String::new(), vec![], false);
        f.settle();
        assert!(f.app.export_status.starts_with("Export failed:"));
        assert_eq!(f.app.saved.as_ref().unwrap().summary, saved);
        assert_eq!(fs::read_to_string(&f.output).unwrap(), second);
    }

    #[test]
    fn rejected_recent_and_stale_events_preserve_project_and_close_does_not_generate() {
        let mut f = Fixture::new();
        f.load();
        f.app.choose(key("sibling.rs"), false);
        let stale = f.app.revision;
        let missing = f.app.cwd.join("unavailable");
        f.app.prefs.remember(missing.clone());
        f.app.load(missing.clone(), &f.output);
        f.app.apply_event(ScanEvent {
            revision: stale,
            update: ScanUpdate::Finished {
                outcome: Outcome::Partial,
                counts: Default::default(),
                detection: Default::default(),
            },
        });
        f.settle();
        assert_eq!(f.app.unavailable, vec![missing]);
        assert!(f.app.input_error.is_some());
        assert!(f.app.can_export(&f.output));
        assert!(!f.app.selected(&key("sibling.rs")));
        f.app.finish_export(
            100,
            0,
            Ok(GenerationSummary {
                output_path: f.output.clone(),
                clipboard: crate::context::SecondaryStatus::NotRequested,
                recursive: false,
                counts: Default::default(),
            }),
        );
        assert!(f.app.saved.is_none());
        f.app.close();
        f.app
            .generate(f.output.clone(), String::new(), vec![], false);
        assert!(f.app.export.is_none());
        assert!(!f.output.exists());
    }

    #[test]
    fn drop_only_adds_dropped_files_and_rejects_foreign_or_mixed_input() {
        let mut f = Fixture::new();
        f.app.drop_paths(vec![f.root.join("sibling.rs")]);
        f.settle();
        assert_eq!(f.app.selection_count(), 1);
        assert!(f.app.selected(&key("sibling.rs")));
        assert!(!f.app.selected(&key("main.rs")));
        f.app.drop_paths(vec![f.root.join("main.rs")]);
        f.settle();
        assert_eq!(f.app.selection_count(), 2);
        let foreign = f.app.cwd.join("foreign.rs");
        fs::write(&foreign, "synthetic").unwrap();
        for paths in [
            vec![f.root.join("main.rs"), foreign],
            vec![f.root.clone(), f.root.join("main.rs")],
        ] {
            f.app.drop_paths(paths);
            f.settle();
            assert!(f
                .app
                .input_error
                .as_deref()
                .unwrap()
                .starts_with("Drop rejected:"));
            assert_eq!(f.app.selection_count(), 2);
        }
        assert!(!f.output.exists());
    }

    #[test]
    fn close_cancels_in_flight_generation_before_join() {
        let mut f = Fixture::new();
        f.load();
        let (release, blocked) = mpsc::channel();
        let work = Job::start(f.app.wake.clone(), move |cancel| {
            blocked.recv_timeout(Duration::from_secs(10)).unwrap();
            cancel.check()?;
            panic!("close did not request cancellation");
        })
        .unwrap();
        f.app.export = Some(ExportJob {
            id: f.app.export_id,
            draft: f.app.draft,
            work,
            stage: Arc::new(std::sync::Mutex::new(
                crate::app_job::ExportStage::Preparing,
            )),
        });
        f.app.close();
        release.send(()).unwrap();
        f.settle();
        assert_eq!(f.app.export_status, "Export cancelled.");
        assert!(!f.output.exists());
    }

    #[test]
    fn stale_drop_and_late_copy_failure_do_not_override_newer_state() {
        let mut f = Fixture::new();
        f.load();
        f.app.choose(key("main.rs"), false);
        let revision = f.app.revision;
        let (release, blocked) = mpsc::channel();
        let original = f.app.root.as_ref().unwrap().path.clone();
        let work = Job::start(f.app.wake.clone(), move |_| {
            blocked.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(DropInput::Files {
                root: original,
                keys: vec![key("main.rs")],
                new_project: false,
            })
        })
        .unwrap();
        f.app.drop_job = Some((revision, work));
        f.app.refresh(&f.output);
        release.send(()).unwrap();
        f.settle();
        assert!(!f.app.selected(&key("main.rs")));

        let snapshot = f.app.draft;
        f.app.changed();
        let clipboard = crate::context::SecondaryStatus::Failed("synthetic clipboard error".into());
        f.app.finish_export(
            f.app.export_id,
            snapshot,
            Ok(GenerationSummary {
                output_path: f.output.clone(),
                clipboard: clipboard.clone(),
                recursive: false,
                counts: Default::default(),
            }),
        );
        let saved = f.app.saved.as_ref().unwrap();
        assert_eq!(saved.summary.clipboard, clipboard);
        assert_eq!(saved.summary.output_path, f.output);
        assert_ne!(saved.draft, f.app.draft);
        assert!(f.app.artifacts.contains(&f.output));
    }
}
