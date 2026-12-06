//! Persistent project, draft and result state. Catalog rows are not selection intent.
use crate::{
    app_job::{resolve_drop, DropInput, ExportJob, Job, ResultAction, ResultActionJob},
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResultActionState {
    Running,
    Succeeded(String),
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResultActionStatus {
    pub action: ResultAction,
    pub path: Option<PathBuf>,
    pub state: ResultActionState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SelectionSource {
    ManualFile { include: bool },
    FolderRule { folder: RelativeKey, include: bool },
    Automatic { recommended: bool },
    Group { recommended: bool },
    ExplicitOnly,
}

pub(crate) struct Controller {
    pub prefs: Preferences,
    pub cwd: PathBuf,
    pub root: Option<ResolvedRoot>,
    pub rows: Vec<Entry>,
    index: BTreeMap<RelativeKey, usize>,
    file_choices: BTreeMap<RelativeKey, bool>,
    search_choices: BTreeMap<RelativeKey, crate::search::Revision>,
    excerpts: BTreeMap<RelativeKey, Coverage>,
    global_detail: Detail,
    file_detail: BTreeMap<RelativeKey, Detail>,
    directory_detail: BTreeMap<RelativeKey, Detail>,
    pub annotate_original_lines: bool,
    pub summary_mode: crate::project_summary::Mode,
    pub ai_text: bool,
    pub detect_duplicates: bool,
    pub omit_duplicates: bool,
    representatives: BTreeSet<RelativeKey>,
    preview_job: Option<(
        u64,
        Revision,
        Job<io::Result<crate::assembled_preview::Preview>>,
    )>,
    pub package_preview: Option<(u64, Revision, crate::assembled_preview::Preview)>,
    pub package_preview_error: Option<String>,
    folder_rules: BTreeMap<RelativeKey, bool>,
    selected: BTreeSet<RelativeKey>,
    inherit: bool,
    extensions: Option<Vec<String>>,
    catalog_epoch: u64,
    search_catalog_epoch: u64,
    project_epoch: u64,
    selection_revision: u64,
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
    pub result_action: Option<ResultActionJob>,
    pub result_action_status: Option<ResultActionStatus>,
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
            file_choices: BTreeMap::new(),
            search_choices: BTreeMap::new(),
            excerpts: BTreeMap::new(),
            global_detail: Detail::Full,
            file_detail: BTreeMap::new(),
            directory_detail: BTreeMap::new(),
            annotate_original_lines: false,
            summary_mode: Default::default(),
            ai_text: false,
            detect_duplicates: true,
            omit_duplicates: false,
            representatives: BTreeSet::new(),
            preview_job: None,
            package_preview: None,
            package_preview_error: None,
            folder_rules: BTreeMap::new(),
            selected: BTreeSet::new(),
            inherit: true,
            extensions: None,
            catalog_epoch: 0,
            search_catalog_epoch: 0,
            project_epoch: 0,
            selection_revision: 0,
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
            result_action: None,
            result_action_status: None,
            artifacts: BTreeSet::new(),
            closing: false,
        })
    }

    #[cfg(test)]
    pub(crate) fn instrument_catalog_for_test(
        &mut self,
        hook: impl Fn(crate::catalog::Operation, &Path) + Send + Sync + 'static,
    ) -> io::Result<()> {
        let wake = Arc::clone(&self.wake);
        self.catalog = CatalogJob::with_hook_for_test(move || wake(), hook)?;
        Ok(())
    }

    pub fn changed(&mut self) {
        self.draft += 1;
        if let Some((_, _, job)) = &self.preview_job {
            job.cancel.cancel();
        }
    }

    pub fn is_scanning(&self) -> bool {
        self.scan.is_some()
    }

    fn submit(&mut self, root: ScanRoot, output: &Path, only: Option<Vec<RelativeKey>>) {
        self.revision += 1;
        if let Some((_, _, job)) = &self.preview_job {
            job.cancel.cancel();
        }
        self.search_catalog_epoch = self.search_catalog_epoch.saturating_add(1);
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
        if let Some(result) = self.preview_job.as_ref().and_then(|(_, _, job)| job.poll()) {
            let (draft, revision, _) = self.preview_job.take().unwrap();
            if draft == self.draft && revision == self.revision {
                match result.and_then(|r| r) {
                    Ok(preview) => self.package_preview = Some((draft, revision, preview)),
                    Err(error) => {
                        self.package_preview_error = Some(format!("Preview failed: {error}"))
                    }
                }
            }
        }
        if let Some(result) = self.export.as_ref().and_then(|job| job.work.poll()) {
            let job = self.export.take().unwrap();
            self.finish_export(job.id, job.draft, result.and_then(|r| r));
        }
        if let Some(result) = self.result_action.as_ref().and_then(|job| job.work.poll()) {
            let job = self.result_action.take().unwrap();
            let cancelled = job.work.cancel.is_cancelled();
            self.finish_result_action(
                job.action,
                Some(job.path),
                cancelled,
                result.and_then(|r| r),
            );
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
                    self.representatives.clear();
                    self.file_choices.clear();
                    self.search_choices.clear();
                    self.excerpts.clear();
                    self.folder_rules.clear();
                    self.inherit = only.is_none();
                }
                if let Some(keys) = only {
                    self.file_choices
                        .extend(keys.into_iter().map(|key| (key, true)));
                }
                self.catalog_epoch = self.catalog_epoch.saturating_add(1);
                if different {
                    self.file_detail.clear();
                    self.directory_detail.clear();
                    self.project_epoch = self.project_epoch.saturating_add(1);
                }
                self.rows.clear();
                self.index.clear();
                self.selected.clear();
                self.selection_revision = self.selection_revision.saturating_add(1);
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
                        .file_choices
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
                            .file_choices
                            .keys()
                            .filter(|key| !self.index.contains_key(*key))
                            .count();
                        self.prune_removed_choices();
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
        if entry.kind != EntryKind::File || entry.state != EntryState::Admitted {
            return false;
        }
        if let Some(include) = self.file_choices.get(&entry.key) {
            return *include;
        }
        if let Some((_, include)) = self.folder_rule_for(&entry.key) {
            return include;
        }
        self.inherit && self.recommended(entry)
    }

    fn recommended(&self, entry: &Entry) -> bool {
        match &self.extensions {
            None => !entry.detection.recommendations.is_empty(),
            Some(extensions) => entry
                .key
                .as_path()
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| extensions.iter().any(|pattern| ext == pattern)),
        }
    }

    fn folder_rule_for(&self, key: &RelativeKey) -> Option<(RelativeKey, bool)> {
        let mut parent = key.as_path().parent();
        while let Some(path) = parent {
            if path.as_os_str().is_empty() {
                break;
            }
            if let Ok(parent_key) = RelativeKey::new(path) {
                if let Some(include) = self.folder_rules.get(&parent_key) {
                    return Some((parent_key, *include));
                }
            }
            parent = path.parent();
        }
        None
    }

    fn recompute_selected(&mut self) -> bool {
        let next: BTreeSet<_> = self
            .rows
            .iter()
            .filter(|entry| self.effective(entry))
            .map(|entry| entry.key.clone())
            .collect();
        if next == self.selected {
            return false;
        }
        self.selected = next;
        self.selection_revision = self.selection_revision.saturating_add(1);
        true
    }

    fn prune_removed_choices(&mut self) {
        let index = &self.index;
        self.file_choices
            .retain(|key, _| index.contains_key(key) || self.excerpts.contains_key(key));
        self.search_choices.retain(|key, _| index.contains_key(key));
        let index = &self.index;
        let rows = &self.rows;
        self.folder_rules.retain(|key, _| {
            index
                .get(key)
                .is_some_and(|index| rows[*index].kind == EntryKind::Directory)
        });
        self.recompute_selected();
    }

    pub fn set_group(&mut self, extensions: Option<Vec<String>>) {
        self.extensions = extensions;
        self.inherit = true;
        self.recompute_selected();
        self.changed();
    }

    /// Number of explicit selected file entries before duplicate omission.
    pub fn selection_count(&self) -> usize {
        self.selected.len()
    }
    pub fn selected(&self, key: &RelativeKey) -> bool {
        self.selected.contains(key)
    }

    pub fn selected_keys(&self) -> &BTreeSet<RelativeKey> {
        &self.selected
    }

    pub fn catalog_epoch(&self) -> u64 {
        self.catalog_epoch
    }

    pub fn project_epoch(&self) -> u64 {
        self.project_epoch
    }

    pub fn selection_revision(&self) -> u64 {
        self.selection_revision
    }

    pub fn discovery_complete(&self) -> bool {
        self.complete
    }

    pub fn has_manual_choices(&self) -> bool {
        !self.file_choices.is_empty() || !self.folder_rules.is_empty() || !self.inherit
    }

    pub fn folder_rule(&self, key: &RelativeKey) -> Option<bool> {
        self.folder_rules.get(key).copied()
    }

    pub fn selectable_file(&self, key: &RelativeKey) -> bool {
        self.index.get(key).is_some_and(|index| {
            let entry = &self.rows[*index];
            entry.kind == EntryKind::File && entry.state == EntryState::Admitted
        })
    }

    pub fn selectable_folder(&self, key: &RelativeKey) -> bool {
        self.index.get(key).is_some_and(|index| {
            let entry = &self.rows[*index];
            entry.kind == EntryKind::Directory && entry.state == EntryState::Admitted
        })
    }

    pub fn selection_source(&self, key: &RelativeKey) -> Option<SelectionSource> {
        let index = *self.index.get(key)?;
        let entry = &self.rows[index];
        if entry.kind != EntryKind::File || entry.state != EntryState::Admitted {
            return None;
        }
        if let Some(include) = self.file_choices.get(key) {
            return Some(SelectionSource::ManualFile { include: *include });
        }
        if let Some((folder, include)) = self.folder_rule_for(key) {
            return Some(SelectionSource::FolderRule { folder, include });
        }
        if !self.inherit {
            return Some(SelectionSource::ExplicitOnly);
        }
        let recommended = self.recommended(entry);
        Some(if self.extensions.is_some() {
            SelectionSource::Group { recommended }
        } else {
            SelectionSource::Automatic { recommended }
        })
    }

    fn admitted(&self, key: &RelativeKey) -> bool {
        self.selectable_file(key)
    }

    pub fn choose(&mut self, key: RelativeKey, selected: bool) {
        if !self.admitted(&key) {
            return;
        }
        self.file_choices.insert(key.clone(), selected);
        self.search_choices.remove(&key);
        self.excerpts.remove(&key);
        if selected {
            if self.selected.insert(key) {
                self.selection_revision = self.selection_revision.saturating_add(1);
            }
        } else {
            if self.selected.remove(&key) {
                self.selection_revision = self.selection_revision.saturating_add(1);
            }
        }
        self.changed();
    }

    #[allow(dead_code)] // Used by the native search UI in the next handoff.
    pub fn search_choice(&self, key: &RelativeKey) -> Option<(crate::search::Revision, bool)> {
        Some((*self.search_choices.get(key)?, *self.file_choices.get(key)?))
    }

    pub(super) fn search_revision_current(&self, revision: crate::search::Revision) -> bool {
        !self.closing
            && self.scan.is_none()
            && self
                .root
                .as_ref()
                .is_some_and(|root| root.identity == revision.root)
            && self.project_epoch == revision.project
            && self.search_catalog_epoch == revision.catalog
            && revision
                .selection
                .is_none_or(|selection| selection == self.selection_revision)
    }

    pub(super) fn search_request(
        &self,
        query: &crate::search::Query,
        matcher: crate::search::Matcher,
        sequence: u64,
        retry: Option<&RelativeKey>,
    ) -> Result<crate::search::Request, String> {
        let root = self
            .root
            .clone()
            .ok_or("Load a project before searching.")?;
        if self.scan.is_some() || self.closing {
            return Err("Wait for the catalog to settle before searching.".into());
        }
        let mut candidates = self.rows.iter().filter(|entry| {
            retry.is_none_or(|key| *key == entry.key)
                && query.includes(entry, self.selected(&entry.key))
        });
        let mut entries: Vec<_> = candidates
            .by_ref()
            .take(crate::search::CANDIDATE_LIMIT)
            .cloned()
            .collect();
        let candidates_capped = candidates.next().is_some();
        if retry.is_some() && entries.len() != 1 {
            return Err("This file is no longer in the current search scope.".into());
        }
        entries.sort_unstable_by(|left, right| left.key.cmp(&right.key));
        let mut artifacts: Vec<_> = self.artifacts.iter().cloned().collect();
        if !self.catalog_output.as_os_str().is_empty() {
            artifacts.push(self.cwd.join(&self.catalog_output));
        }
        Ok(crate::search::Request {
            revision: crate::search::Revision {
                root: root.identity,
                project: self.project_epoch,
                catalog: self.search_catalog_epoch,
                query: sequence,
                selection: query
                    .selection_dependent()
                    .then_some(self.selection_revision),
            },
            root,
            entries,
            artifacts,
            artifact_snapshot: None,
            discovery_complete: self.complete,
            candidates_capped,
            retry: retry.is_some(),
            limits: crate::search::Limits::default(),
            matcher,
        })
    }

    pub(super) fn apply_search_result(
        &mut self,
        result: &crate::search::Results,
        action: crate::search_job::Action,
        target: crate::search_job::Target<'_>,
        excerpt_radius: Option<usize>,
        rebuild: bool,
    ) -> Result<usize, &'static str> {
        use crate::search_job::{Action, Target};
        let revision = result.revision;
        if !self.search_revision_current(revision) {
            return Err("Search selection target is stale or no longer eligible.");
        }
        if action == Action::Replace
            && (!self.complete || !result.complete() || result.single_file_retry)
        {
            return Err("Replacement requires fresh, complete results for the full query.");
        }
        let chosen = match target {
            Target::AllAdmitted => None,
            Target::Chosen(keys) => Some(keys),
        };
        let keys: BTreeSet<_> = result
            .rows
            .iter()
            .filter(|row| row.admitted && chosen.is_none_or(|keys| keys.contains(&row.key)))
            .map(|row| row.key.clone())
            .collect();
        if chosen.is_some_and(|chosen| chosen.len() != keys.len())
            || keys.iter().any(|key| !self.admitted(key))
        {
            return Err("Some chosen files are not eligible matches in the current result.");
        }
        if keys.is_empty() || (action == Action::Toggle && keys.len() != 1) {
            return Err("Choose eligible matches (exactly one for Toggle).");
        }
        let mut changes = Vec::with_capacity(keys.len());
        for row in result.rows.iter().filter(|row| keys.contains(&row.key)) {
            let key = &row.key;
            let include = match action {
                Action::Add | Action::Replace => true,
                Action::Remove => false,
                Action::Toggle => !self.selected(key),
            };
            let mut coverage = None;
            if let Some(radius) = excerpt_radius.filter(|_| include) {
                let existing = (action != Action::Replace)
                    .then(|| self.excerpts.get(key))
                    .flatten();
                // Existing whole-file inclusion subsumes an additive excerpt.
                if action == Action::Replace || !self.selected(key) || existing.is_some() {
                    if !self.effective_detail(key).accepts_excerpts() {
                        return Err("Outline and Public interface require whole files. Choose a compatible detail mode or add whole current files.");
                    }
                    let Coverage::Excerpts {
                        revision,
                        mut lines,
                    } = row.excerpt(radius)?
                    else {
                        unreachable!("excerpt action returns excerpt coverage")
                    };
                    if let Some(Coverage::Excerpts {
                        revision: old,
                        lines: previous,
                    }) = existing
                    {
                        if !rebuild {
                            if *old != revision {
                                return Err("Stored excerpts are stale. Enable Rebuild excerpts and apply freshly rerun results, or add whole current files.");
                            }
                            lines.extend_from_slice(previous);
                            lines = crate::source_span::merge(lines);
                        }
                    }
                    if lines.len() > 4096 {
                        return Err("Too many accumulated excerpt ranges; rebuild with a narrower query or choose whole files.");
                    }
                    coverage = Some(Coverage::Excerpts { revision, lines });
                }
            }
            changes.push((key.clone(), include, coverage));
        }
        if action == Action::Replace {
            self.file_choices.clear();
            self.search_choices.clear();
            self.excerpts.clear();
            self.folder_rules.clear();
            self.inherit = false;
        }
        let count = keys.len();
        for (key, include, coverage) in changes {
            if let Some(coverage) = coverage {
                self.excerpts.insert(key.clone(), coverage);
            } else {
                self.excerpts.remove(&key);
            }
            self.search_choices.insert(key.clone(), revision);
            self.file_choices.insert(key, include);
        }
        self.recompute_selected();
        self.changed();
        Ok(count)
    }

    pub fn excerpt(&self, key: &RelativeKey) -> Option<&Coverage> {
        self.excerpts.get(key)
    }

    pub fn global_detail(&self) -> Detail {
        self.global_detail
    }

    pub fn detail_override(&self, key: &RelativeKey, directory: bool) -> Option<Detail> {
        if directory {
            &self.directory_detail
        } else {
            &self.file_detail
        }
        .get(key)
        .copied()
    }

    pub fn effective_detail(&self, key: &RelativeKey) -> Detail {
        self.detail_override(key, false)
            .unwrap_or_else(|| self.inherited_detail(key))
    }

    pub fn inherited_detail(&self, key: &RelativeKey) -> Detail {
        key.as_path()
            .ancestors()
            .skip(1)
            .find_map(|parent| {
                RelativeKey::new(parent)
                    .ok()
                    .and_then(|parent| self.directory_detail.get(&parent).copied())
            })
            .unwrap_or(self.global_detail)
    }

    pub fn detail_description(&self, key: &RelativeKey) -> String {
        let detail = self.effective_detail(key);
        if detail.requires_rust() && !crate::detail_transform::supports_rust(key.as_path()) {
            format!(
                "{} → Full source (no syntax adapter for this file)",
                detail.label()
            )
        } else if detail.requires_rust() {
            format!(
                "{} requested; unsafe or unsupported Rust falls back to Full source",
                detail.label()
            )
        } else {
            detail.label().into()
        }
    }

    fn validate_detail(&self) -> Result<(), &'static str> {
        if self
            .excerpts
            .keys()
            .any(|key| !self.effective_detail(key).accepts_excerpts())
        {
            return Err("Detail unchanged: Outline and Public interface require whole files. Explicitly convert the affected excerpts to whole current files, or keep a compatible file override.");
        }
        Ok(())
    }

    pub fn set_global_detail(&mut self, detail: Detail) -> Result<(), &'static str> {
        let old = std::mem::replace(&mut self.global_detail, detail);
        if let Err(error) = self.validate_detail() {
            self.global_detail = old;
            return Err(error);
        }
        self.changed();
        Ok(())
    }

    pub fn set_detail_override(
        &mut self,
        key: RelativeKey,
        directory: bool,
        detail: Option<Detail>,
    ) -> Result<(), &'static str> {
        let old = self.replace_detail_override(&key, directory, detail);
        if let Err(error) = self.validate_detail() {
            self.replace_detail_override(&key, directory, old);
            return Err(error);
        }
        self.changed();
        Ok(())
    }

    fn replace_detail_override(
        &mut self,
        key: &RelativeKey,
        directory: bool,
        detail: Option<Detail>,
    ) -> Option<Detail> {
        let map = if directory {
            &mut self.directory_detail
        } else {
            &mut self.file_detail
        };
        match detail {
            Some(detail) => map.insert(key.clone(), detail),
            None => map.remove(key),
        }
    }

    pub fn unavailable_excerpt(&self) -> Option<&RelativeKey> {
        self.excerpts.keys().find(|key| !self.selected(key))
    }

    pub fn discard_unavailable_excerpt(&mut self, key: &RelativeKey) {
        if !self.selected(key) && self.excerpts.remove(key).is_some() {
            self.file_choices.remove(key);
            self.search_choices.remove(key);
            self.changed();
        }
    }

    /// A folder rule affects every current and later eligible descendant,
    /// independent of view state. It replaces older nested rules and exact
    /// descendant choices; later per-file choices remain more specific until
    /// another folder operation or reset.
    pub fn choose_folder(&mut self, folder: RelativeKey, include: bool) {
        if !self.selectable_folder(&folder) {
            return;
        }
        self.file_choices
            .retain(|key, _| !key.as_path().starts_with(folder.as_path()));
        self.search_choices
            .retain(|key, _| !key.as_path().starts_with(folder.as_path()));
        self.excerpts
            .retain(|key, _| !key.as_path().starts_with(folder.as_path()));
        self.folder_rules
            .retain(|key, _| !key.as_path().starts_with(folder.as_path()));
        self.folder_rules.insert(folder, include);
        self.recompute_selected();
        self.changed();
    }

    /// Replace all current choices with the eligible file or descendants of
    /// the chosen folder. A folder rule also applies to later discoveries.
    pub fn include_only(&mut self, key: &RelativeKey) {
        let include_file = self.selectable_file(key);
        let include_folder = self.selectable_folder(key);
        if !include_file && !include_folder {
            return;
        }
        self.file_choices.clear();
        self.search_choices.clear();
        self.excerpts.clear();
        self.folder_rules.clear();
        self.inherit = false;
        if include_file {
            self.file_choices.insert(key.clone(), true);
        } else {
            self.folder_rules.insert(key.clone(), true);
        }
        self.recompute_selected();
        self.changed();
    }

    /// Select the complete eligible catalog only after discovery is finished;
    /// partial scans must not be presented as an "all files" operation.
    pub fn select_all_eligible(&mut self) -> bool {
        if !self.complete || self.scan.is_some() {
            return false;
        }
        self.file_choices.clear();
        self.search_choices.clear();
        self.excerpts.clear();
        self.folder_rules.clear();
        self.inherit = false;
        self.file_choices.extend(
            self.rows
                .iter()
                .filter(|entry| {
                    entry.kind == EntryKind::File && entry.state == EntryState::Admitted
                })
                .map(|entry| (entry.key.clone(), true)),
        );
        self.recompute_selected();
        self.changed();
        true
    }

    /// Remove every exact and folder choice, returning to the active Auto or
    /// manual-group recommendation. A drop-only root also re-enables that
    /// recommendation when the user explicitly requests a reset.
    pub fn reset_to_recommended(&mut self) {
        if !self.has_manual_choices() {
            return;
        }
        self.file_choices.clear();
        self.search_choices.clear();
        self.excerpts.clear();
        self.folder_rules.clear();
        self.inherit = true;
        self.recompute_selected();
        self.changed();
    }

    pub fn can_export(&self, output: &Path) -> bool {
        !self.closing
            && self.export.is_none()
            && self.result_action.is_none()
            && self.preview_job.is_none()
            && self.scan.is_none()
            && self.drop_job.is_none()
            && self.complete
            && self.root.is_some()
            && !self.selected.is_empty()
            && !output.as_os_str().is_empty()
    }

    pub fn generate(&mut self, output: PathBuf, composed_instructions: String, copy: bool) {
        if !self.can_export(&output) {
            return;
        }
        if self.catalog_output != output {
            self.refresh(&output);
            self.export_status =
                "Destination changed; review the refreshed selection and Generate again.".into();
            return;
        }
        if let Some(key) = self.unavailable_excerpt() {
            self.export_status = format!(
                "Excerpt source {:?} is unavailable; restore and refresh it, or discard the unavailable selection in Repository search.",
                key.as_path()
            );
            return;
        }
        let root = self.root.as_ref().unwrap();
        let request = self.package_request(output, composed_instructions, copy);
        let options = self.package_options();
        self.export_id += 1;
        match ExportJob::start(
            self.export_id,
            self.draft,
            root,
            request,
            options,
            self.wake.clone(),
        ) {
            Ok(job) => {
                self.export = Some(job);
                self.export_status = String::new();
            }
            Err(err) => self.export_status = format!("Cannot start export: {err}"),
        }
    }

    pub fn run_result_action(&mut self, action: ResultAction) {
        if self.closing || self.export.is_some() || self.result_action.is_some() {
            return;
        }
        let Some((path, artifact)) = self.saved.as_ref().map(|saved| {
            let artifact = saved.summary.published_artifact.clone();
            let path = artifact
                .as_ref()
                .map(|artifact| artifact.path.clone())
                .unwrap_or_else(|| saved.summary.output_path.clone());
            (path, artifact)
        }) else {
            self.result_action_status = Some(ResultActionStatus {
                action,
                path: None,
                state: ResultActionState::Failed(
                    "No successful output artifact is available.".into(),
                ),
            });
            return;
        };
        self.result_action_status = Some(ResultActionStatus {
            action,
            path: Some(path.clone()),
            state: ResultActionState::Running,
        });
        match ResultActionJob::start(action, path.clone(), artifact, self.wake.clone()) {
            Ok(job) => self.result_action = Some(job),
            Err(error) => {
                self.result_action_status = Some(ResultActionStatus {
                    action,
                    path: Some(path),
                    state: ResultActionState::Failed(error.to_string()),
                });
            }
        }
    }

    pub fn cancel_result_action(&self) {
        if let Some(job) = &self.result_action {
            job.work.cancel.cancel();
        }
    }

    fn finish_result_action(
        &mut self,
        action: ResultAction,
        path: Option<PathBuf>,
        cancelled: bool,
        result: io::Result<String>,
    ) {
        let state = match result {
            Ok(message) => ResultActionState::Succeeded(message),
            Err(error) if cancelled && error.kind() == io::ErrorKind::Interrupted => {
                ResultActionState::Cancelled
            }
            Err(error) => ResultActionState::Failed(error.to_string()),
        };
        self.result_action_status = Some(ResultActionStatus {
            action,
            path,
            state,
        });
    }

    fn package_request(
        &self,
        output: PathBuf,
        composed_instructions: String,
        copy: bool,
    ) -> TagGenerationRequest {
        TagGenerationRequest {
            root_dir: self.root.as_ref().unwrap().path.clone(),
            selection: SelectionPolicy::Explicit {
                default_detail: self.global_detail,
                annotate_original_lines: self.annotate_original_lines,
                files: self
                    .selected
                    .iter()
                    .map(|key| Selection {
                        key: key.clone(),
                        coverage: self.excerpts.get(key).cloned().unwrap_or(Coverage::Full),
                        detail: Some(self.effective_detail(key)),
                    })
                    .collect(),
            },
            output_path: output,
            additional_commands: String::new(),
            preset_texts: Vec::new(),
            composed_instructions: Some(composed_instructions),
            copy_to_clipboard: copy,
            open_after: false,
        }
    }

    fn package_options(&self) -> crate::generation::PackageOptions {
        crate::generation::PackageOptions {
            ai_text_plan_complete: self.ai_text.then_some(self.complete),
            mode: self.summary_mode,
            facts: Arc::new(crate::project_summary::CatalogFacts {
                rows: if matches!(
                    self.summary_mode,
                    crate::project_summary::Mode::Standard | crate::project_summary::Mode::Detailed
                ) {
                    self.rows.clone()
                } else {
                    vec![]
                },
                detection: self.detection.clone(),
            }),
            detect_duplicates: self.detect_duplicates,
            omit_duplicates: self.omit_duplicates,
            representatives: self.representatives.clone(),
            require_representative_equivalence: false,
        }
    }

    pub fn start_package_preview(&mut self, output: PathBuf, composed_instructions: String) {
        if !self.can_export(&output) {
            return;
        }
        self.package_preview_error = None;
        if self.catalog_output != output {
            self.refresh(&output);
            self.package_preview_error = Some(
                "Destination changed; review the refreshed selection and request preview again."
                    .into(),
            );
            return;
        }
        if let Some(key) = self.unavailable_excerpt() {
            self.package_preview_error = Some(format!("Excerpt source {:?} is unavailable; restore and refresh it, or discard the unavailable selection.", key.as_path()));
            return;
        }
        let root = self.root.as_ref().unwrap().identity;
        let request = self.package_request(output, composed_instructions, false);
        let options = self.package_options();
        match Job::start(self.wake.clone(), move |cancel| {
            crate::assembled_preview::load(request, options, root, cancel)
        }) {
            Ok(job) => self.preview_job = Some((self.draft, self.revision, job)),
            Err(err) => self.package_preview_error = Some(format!("Cannot start preview: {err}")),
        }
    }

    pub fn preview_busy(&self) -> bool {
        self.preview_job.is_some()
    }

    pub fn cancel_package_preview(&self) {
        if let Some((_, _, job)) = &self.preview_job {
            job.cancel.cancel();
        }
    }

    pub fn preview_is_current(&self) -> bool {
        self.package_preview_error.is_none()
            && !self.preview_busy()
            && self
                .package_preview
                .as_ref()
                .is_some_and(|(draft, revision, _)| {
                    *draft == self.draft && *revision == self.revision && !self.is_scanning()
                })
    }

    pub fn duplicate_groups(&self) -> Option<(&[Vec<RelativeKey>], bool)> {
        let preview = self
            .package_preview
            .as_ref()
            .map(|(_, _, preview)| (preview.groups.as_slice(), self.preview_is_current()));
        let saved = self.saved.as_ref().map(|saved| {
            (
                saved.summary.detail.duplicate_groups.as_slice(),
                saved.draft == self.draft && !self.is_scanning(),
            )
        });
        preview
            .filter(|(_, current)| *current)
            .or(saved.filter(|(_, current)| *current))
            .or(preview)
            .or(saved)
    }

    pub fn preferred_representative(&self, key: &RelativeKey) -> bool {
        self.representatives.contains(key)
    }

    pub fn prefer_representative(&mut self, group: &[RelativeKey], key: RelativeKey) {
        if !self.selected.contains(&key) || !group.contains(&key) {
            return;
        }
        for member in group {
            self.representatives.remove(member);
        }
        self.representatives.insert(key);
        self.changed();
    }

    fn finish_export(&mut self, id: u64, draft: u64, result: io::Result<GenerationSummary>) {
        if id != self.export_id {
            return;
        }
        match result {
            Ok(summary) => {
                if self.package_preview.as_ref().is_some_and(
                    |(preview_draft, revision, preview)| {
                        *preview_draft == draft
                            && *revision == self.revision
                            && preview.hash != summary.detail.package_hash
                    },
                ) {
                    self.package_preview_error = Some("Current export bytes differ from this preview; inputs changed since it was rendered.".into());
                }
                self.artifacts.insert(summary.output_path.clone());
                self.search_catalog_epoch = self.search_catalog_epoch.saturating_add(1);
                self.saved = Some(Saved { draft, summary });
                self.result_action_status = None;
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
        self.cancel_package_preview();
        self.cancel_scan();
        self.drop_job = None;
        if let Some(job) = &self.export {
            job.work.cancel.cancel();
        }
        self.cancel_result_action();
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.close();
        if let Some(job) = &mut self.export {
            job.work.join();
        }
        if let Some(job) = &mut self.result_action {
            job.work.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::{Counts, Diagnostic},
        detection::{LanguageKind, RecommendationReason, RowDetection},
    };
    use std::{fs, path::Path, sync::mpsc, time::Duration};

    struct Fixture {
        _dir: tempfile::TempDir,
        wake: mpsc::Receiver<()>,
        app: Controller,
        root: PathBuf,
        output: PathBuf,
    }

    #[test]
    fn detail_precedence_and_incompatible_changes_preserve_excerpt_and_draft() {
        let mut fixture = Fixture::new();
        let app = &mut fixture.app;
        let key = |s| RelativeKey::new(Path::new(s)).unwrap();
        let file = key("src/inner/a.rs");
        let outer = key("src");
        let inner = key("src/inner");
        assert_eq!(app.effective_detail(&file), Detail::Full);
        app.set_global_detail(Detail::Outline).unwrap();
        app.set_detail_override(outer, true, Some(Detail::PublicInterface))
            .unwrap();
        app.set_detail_override(inner.clone(), true, Some(Detail::Compact))
            .unwrap();
        assert_eq!(app.effective_detail(&file), Detail::Compact);
        let excerpt = Coverage::Excerpts {
            revision: crate::context::ContentRevision([1; 32]),
            lines: vec![crate::source_span::range(2, 2)],
        };
        app.excerpts.insert(file.clone(), excerpt.clone());
        let draft = app.draft;
        assert!(app.set_detail_override(inner, true, None).is_err());
        assert!(app
            .set_detail_override(file.clone(), false, Some(Detail::Outline))
            .is_err());
        assert_eq!(app.draft, draft);
        assert_eq!(app.excerpt(&file), Some(&excerpt));
        assert_eq!(app.effective_detail(&file), Detail::Compact);
        app.set_detail_override(file.clone(), false, Some(Detail::PathOnly))
            .unwrap();
        assert_eq!(app.effective_detail(&file), Detail::PathOnly);
        app.set_detail_override(file.clone(), false, None).unwrap();
        assert_eq!(app.effective_detail(&file), Detail::Compact);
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
                    && self.app.result_action.is_none()
                    && !self.app.preview_busy()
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

    fn entry(
        path: &str,
        kind: EntryKind,
        state: EntryState,
        recommended: bool,
        bytes: Option<u64>,
    ) -> Entry {
        let mut detection = RowDetection::default();
        if recommended {
            detection
                .recommendations
                .insert(RecommendationReason::Source(LanguageKind::Rust));
        }
        Entry {
            key: key(path),
            kind,
            state,
            reason: if state == EntryState::Admitted {
                crate::catalog_policy::Reason::Ordinary
            } else {
                crate::catalog_policy::Reason::Protected
            },
            bytes,
            modified: None,
            identity: None,
            detection,
        }
    }

    fn start_synthetic_refresh(app: &mut Controller, output: &Path) -> Revision {
        let root = app.root.clone().expect("fixture project was loaded");
        app.revision += 1;
        let revision = app.revision;
        app.scan = Some(Scan {
            revision,
            requested: None,
            only: None,
            drop_only: false,
            validated: false,
            cancelled: false,
            output: output.to_owned(),
        });
        app.apply_event(ScanEvent {
            revision,
            update: ScanUpdate::Validated(root),
        });
        revision
    }

    fn append_batch(app: &mut Controller, revision: Revision, entries: Vec<Entry>) {
        let observed = app.rows.len() + entries.len();
        let admitted_files = app
            .rows
            .iter()
            .chain(entries.iter())
            .filter(|entry| entry.kind == EntryKind::File && entry.state == EntryState::Admitted)
            .count();
        app.apply_event(ScanEvent {
            revision,
            update: ScanUpdate::Batch {
                entries,
                counts: Counts {
                    observed,
                    admitted_files,
                    ..Counts::default()
                },
                diagnostics: Vec::<Diagnostic>::new(),
            },
        });
    }

    fn finish_synthetic_scan(app: &mut Controller, revision: Revision, outcome: Outcome) {
        app.apply_event(ScanEvent {
            revision,
            update: ScanUpdate::Finished {
                outcome,
                counts: Counts::default(),
                detection: DetectionReport::default(),
            },
        });
    }

    #[test]
    fn repeat_exact_export_then_failure_keeps_last_artifact() {
        let mut f = Fixture::new();
        f.load();
        f.app.choose(key("sibling.rs"), false);
        assert!(f.app.selected(&key("main.rs")));
        f.app.generate(
            f.output.clone(),
            "one unique preset\n\nmanual".into(),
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
            "one unique preset\n\nmanual".into(),
            false,
        );
        f.settle();
        let second = fs::read_to_string(&f.output).unwrap();
        assert!(second.contains("second_synthetic") && !second.contains("first_synthetic"));
        assert_eq!(second.matches("one unique preset").count(), 1);
        let saved = f.app.saved.as_ref().unwrap().summary.clone();
        fs::remove_file(f.root.join("main.rs")).unwrap();
        f.app.generate(f.output.clone(), String::new(), false);
        f.settle();
        assert!(f.app.export_status.starts_with("Export failed:"));
        assert_eq!(f.app.saved.as_ref().unwrap().summary, saved);
        assert_eq!(fs::read_to_string(&f.output).unwrap(), second);
    }

    #[test]
    fn missing_last_artifact_action_fails_separately_without_regenerating() {
        let mut f = Fixture::new();
        f.load();
        f.app
            .generate(f.output.clone(), "synthetic instructions".into(), false);
        f.settle();

        let saved = f.app.saved.as_ref().unwrap().summary.clone();
        fs::remove_file(&saved.output_path).unwrap();
        f.app.export_status = "Newer draft is still available.".into();
        f.app.run_result_action(ResultAction::OpenFile);
        f.settle();

        assert_eq!(f.app.saved.as_ref().unwrap().summary, saved);
        assert!(
            !f.output.exists(),
            "result action must not regenerate output"
        );
        assert_eq!(f.app.export_status, "Newer draft is still available.");
        let status = f.app.result_action_status.as_ref().unwrap();
        assert_eq!(status.action, ResultAction::OpenFile);
        assert_eq!(status.path.as_deref(), Some(saved.output_path.as_path()));
        assert!(matches!(
            &status.state,
            ResultActionState::Failed(message) if message.contains("no longer exists")
        ));
    }

    #[test]
    fn result_action_does_not_copy_a_replacement_at_the_saved_path() {
        let mut f = Fixture::new();
        f.load();
        f.app.generate(f.output.clone(), String::new(), false);
        f.settle();

        let saved = f.app.saved.as_ref().unwrap().summary.clone();
        let replacement = f.app.cwd.join("replacement.txt");
        fs::rename(&saved.output_path, &replacement).unwrap();
        fs::write(&saved.output_path, "synthetic replacement artifact").unwrap();
        f.app.run_result_action(ResultAction::CopyContents);
        f.settle();

        assert_eq!(f.app.saved.as_ref().unwrap().summary, saved);
        assert_eq!(
            fs::read_to_string(&saved.output_path).unwrap(),
            "synthetic replacement artifact"
        );
        let status = f.app.result_action_status.as_ref().unwrap();
        assert!(matches!(
            &status.state,
            ResultActionState::Failed(message) if message.contains("replaced")
        ));
    }

    #[test]
    fn clipboard_action_failure_keeps_the_saved_artifact_and_export_status() {
        let mut f = Fixture::new();
        f.load();
        f.app.generate(f.output.clone(), String::new(), false);
        f.settle();

        let saved = f.app.saved.as_ref().unwrap().summary.clone();
        let export_status = "A newer export failed.".to_owned();
        f.app.export_status = export_status.clone();
        let path = saved.output_path.clone();
        f.app.result_action_status = Some(ResultActionStatus {
            action: ResultAction::CopyContents,
            path: Some(path.clone()),
            state: ResultActionState::Running,
        });
        f.app.result_action = Some(ResultActionJob {
            action: ResultAction::CopyContents,
            path,
            work: Job::start(f.app.wake.clone(), |_| {
                Err(io::Error::other("synthetic clipboard failure"))
            })
            .unwrap(),
        });
        f.settle();

        assert_eq!(f.app.saved.as_ref().unwrap().summary, saved);
        assert_eq!(f.app.export_status, export_status);
        assert!(matches!(
            &f.app.result_action_status.as_ref().unwrap().state,
            ResultActionState::Failed(error) if error.contains("synthetic clipboard failure")
        ));
        assert!(f.output.exists());
    }

    #[test]
    fn repeated_final_composition_is_embedded_verbatim_once() {
        let mut f = Fixture::new();
        f.load();
        let instructions = "before\n  exact final block  \nwith trailing space \nafter";

        f.app.generate(f.output.clone(), instructions.into(), false);
        f.settle();
        let first = fs::read(&f.output).unwrap();
        let first_text = String::from_utf8(first.clone()).unwrap();
        assert!(first_text.contains(instructions));
        assert_eq!(first_text.matches("exact final block").count(), 1);

        f.app.generate(f.output.clone(), instructions.into(), false);
        f.settle();
        assert_eq!(fs::read(&f.output).unwrap(), first);
        let second = fs::read_to_string(&f.output).unwrap();
        assert_eq!(second.matches("exact final block").count(), 1);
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
                detail: Default::default(),
                recursive: false,
                counts: Default::default(),
                elapsed: Duration::ZERO,
                published_artifact: None,
            }),
        );
        assert!(f.app.saved.is_none());
        f.app.close();
        f.app.generate(f.output.clone(), String::new(), false);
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
    fn ai_text_opt_in_only_changes_package_draft_and_uses_shared_preview() {
        let mut f = Fixture::new();
        f.load();
        assert!(!f.app.ai_text);
        f.app.start_package_preview(f.output.clone(), String::new());
        f.settle();
        assert!(f.app.preview_is_current());
        f.app.ai_text = true;
        f.app.changed();
        assert!(!f.app.preview_is_current());
        f.app
            .start_package_preview(f.output.clone(), "exact task".to_owned());
        f.settle();
        assert!(f.app.preview_is_current());
        let text = f.app.package_preview.as_ref().unwrap().2.pages.concat();
        assert!(text.starts_with(crate::ai_text::GUIDE));
        f.app
            .generate(f.output.clone(), "exact task".to_owned(), false);
        f.settle();
        assert_eq!(fs::read(&f.output).unwrap(), text.as_bytes());
    }

    #[test]
    fn package_preview_does_not_publish_and_is_stale_after_source_or_draft_changes() {
        let mut f = Fixture::new();
        f.load();
        assert_eq!(f.app.summary_mode, crate::project_summary::Mode::Standard);
        assert!(f.app.detect_duplicates && !f.app.omit_duplicates);
        f.app.start_package_preview(f.output.clone(), String::new());
        f.settle();
        assert!(f.app.preview_is_current());
        assert!(!f.output.exists());
        f.app.changed();
        assert!(!f.app.preview_is_current());
        f.app.start_package_preview(f.output.clone(), String::new());
        f.settle();
        fs::write(f.root.join("main.rs"), "fn main() { /* fresh bytes */ }").unwrap();
        f.app.generate(f.output.clone(), String::new(), false);
        f.settle();
        assert!(fs::read_to_string(&f.output)
            .unwrap()
            .contains("fresh bytes"));
        assert!(!f.app.preview_is_current());
        assert!(f
            .app
            .package_preview_error
            .as_deref()
            .unwrap()
            .contains("inputs changed"));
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
                detail: Default::default(),
                recursive: false,
                counts: Default::default(),
                elapsed: Duration::ZERO,
                published_artifact: None,
            }),
        );
        let saved = f.app.saved.as_ref().unwrap();
        assert_eq!(saved.summary.clipboard, clipboard);
        assert_eq!(saved.summary.output_path, f.output);
        assert_ne!(saved.draft, f.app.draft);
        assert!(f.app.artifacts.contains(&f.output));
    }

    #[test]
    fn per_file_choices_survive_group_changes_until_explicit_recommendation_reset() {
        let mut f = Fixture::new();
        fs::write(f.root.join("support.toml"), "synthetic support").unwrap();
        fs::write(
            f.root.join("manual.data"),
            "synthetic extensionless support",
        )
        .unwrap();
        f.load();

        f.app.choose(key("manual.data"), true);
        f.app.choose(key("main.rs"), false);
        f.app.set_group(Some(vec!["toml".into()]));
        assert_eq!(
            f.app.selected_keys().clone(),
            [key("manual.data"), key("support.toml")]
                .into_iter()
                .collect()
        );
        assert_eq!(
            f.app.selection_source(&key("manual.data")),
            Some(SelectionSource::ManualFile { include: true })
        );
        assert_eq!(
            f.app.selection_source(&key("main.rs")),
            Some(SelectionSource::ManualFile { include: false })
        );

        f.app.set_group(Some(vec!["rs".into()]));
        assert_eq!(
            f.app.selected_keys().clone(),
            [key("manual.data"), key("sibling.rs")]
                .into_iter()
                .collect()
        );
        f.app.reset_to_recommended();
        assert!(f.app.file_choices.is_empty());
        assert!(f.app.folder_rules.is_empty());
        assert_eq!(
            f.app.selected_keys().clone(),
            [key("main.rs"), key("sibling.rs")].into_iter().collect()
        );
        assert_eq!(
            f.app.selection_source(&key("sibling.rs")),
            Some(SelectionSource::Group { recommended: true })
        );
    }

    #[test]
    fn folder_rules_cover_all_descendants_and_apply_to_later_incomplete_batches() {
        let mut f = Fixture::new();
        fs::create_dir(f.root.join("src")).unwrap();
        fs::write(f.root.join("src/first.rs"), "fn first() {}").unwrap();
        fs::create_dir(f.root.join("src2")).unwrap();
        fs::write(f.root.join("src2/outside.data"), "synthetic").unwrap();
        f.load();

        let revision = start_synthetic_refresh(&mut f.app, &f.output);
        append_batch(
            &mut f.app,
            revision,
            vec![
                entry(
                    "src",
                    EntryKind::Directory,
                    EntryState::Admitted,
                    false,
                    None,
                ),
                entry(
                    "src/first.rs",
                    EntryKind::File,
                    EntryState::Admitted,
                    true,
                    Some(1),
                ),
                entry(
                    "src2",
                    EntryKind::Directory,
                    EntryState::Admitted,
                    false,
                    None,
                ),
                entry(
                    "src2/outside.data",
                    EntryKind::File,
                    EntryState::Admitted,
                    false,
                    Some(3),
                ),
            ],
        );
        f.app.choose(key("src/first.rs"), false);
        f.app.choose_folder(key("src"), true);
        assert!(f.app.selected(&key("src/first.rs")));
        assert!(!f.app.selected(&key("src2/outside.data")));
        assert_eq!(f.app.folder_rule(&key("src")), Some(true));
        f.app.choose(key("src/first.rs"), false);
        assert!(!f.app.selected(&key("src/first.rs")));

        append_batch(
            &mut f.app,
            revision,
            vec![
                entry(
                    "src/deep",
                    EntryKind::Directory,
                    EntryState::Admitted,
                    false,
                    None,
                ),
                entry(
                    "src/deep/new-support",
                    EntryKind::File,
                    EntryState::Admitted,
                    false,
                    Some(7),
                ),
            ],
        );
        assert!(f.app.selected(&key("src/deep/new-support")));
        assert!(!f.app.selected(&key("src/first.rs")));
        assert_eq!(
            f.app.selection_source(&key("src/deep/new-support")),
            Some(SelectionSource::FolderRule {
                folder: key("src"),
                include: true
            })
        );
        finish_synthetic_scan(&mut f.app, revision, Outcome::Partial);
        assert!(!f.app.discovery_complete());
    }

    #[test]
    fn changing_group_after_drop_enables_recommendations_without_erasing_drop_choice() {
        let mut f = Fixture::new();
        f.app.drop_paths(vec![f.root.join("sibling.rs")]);
        f.settle();
        assert_eq!(
            f.app.selected_keys().clone(),
            [key("sibling.rs")].into_iter().collect()
        );

        f.app.set_group(Some(vec!["rs".into()]));
        assert_eq!(
            f.app.selected_keys().clone(),
            [key("main.rs"), key("sibling.rs")].into_iter().collect()
        );
        f.app.choose(key("main.rs"), false);
        f.app.set_group(None);
        assert_eq!(
            f.app.selected_keys().clone(),
            [key("sibling.rs")].into_iter().collect()
        );
    }

    #[test]
    fn same_root_refresh_keeps_rules_and_valid_choices_deletion_prunes_stale_keys() {
        let mut f = Fixture::new();
        fs::create_dir(f.root.join("src")).unwrap();
        fs::write(f.root.join("src/a.rs"), "fn a() {}").unwrap();
        fs::write(f.root.join("src/b.rs"), "fn b() {}").unwrap();
        fs::write(f.root.join("src/support.data"), "synthetic").unwrap();
        f.load();

        f.app.choose_folder(key("src"), true);
        f.app.choose(key("src/b.rs"), false);
        assert!(f.app.selected(&key("src/support.data")));
        fs::remove_file(f.root.join("src/support.data")).unwrap();
        fs::write(f.root.join("src/new.rs"), "fn new_file() {}").unwrap();
        f.app.refresh(&f.output);
        f.settle();

        assert!(f.app.selected(&key("src/a.rs")));
        assert!(f.app.selected(&key("src/new.rs")));
        assert!(!f.app.selected(&key("src/b.rs")));
        assert_eq!(f.app.folder_rule(&key("src")), Some(true));
        assert_eq!(f.app.file_choices.get(&key("src/b.rs")), Some(&false));
        assert!(!f.app.file_choices.contains_key(&key("src/support.data")));
        assert!(!f.app.index.contains_key(&key("src/support.data")));

        let second_root = f.app.cwd.join("second synthetic project");
        fs::create_dir_all(second_root.join("src")).unwrap();
        fs::write(second_root.join("src/only.rs"), "fn second_root() {}").unwrap();
        fs::write(second_root.join("src/support.data"), "synthetic").unwrap();
        f.app.load(second_root.clone(), &f.output);
        f.settle();

        assert!(f.app.file_choices.is_empty());
        assert!(f.app.folder_rules.is_empty());
        assert!(f.app.selected(&key("src/only.rs")));
        assert!(!f.app.selected(&key("src/support.data")));
    }

    #[test]
    fn protected_and_binary_descendants_never_inherit_folder_selection() {
        let mut f = Fixture::new();
        fs::create_dir(f.root.join("src")).unwrap();
        fs::write(f.root.join("src/.env"), "SYNTHETIC_NOT_A_SECRET").unwrap();
        fs::write(f.root.join("src/tool.exe"), "synthetic binary marker").unwrap();
        fs::write(f.root.join("src/support.data"), "synthetic support").unwrap();
        f.load();

        assert!(!f.app.selectable_file(&key("src/.env")));
        assert!(!f.app.selectable_file(&key("src/tool.exe")));
        assert!(f.app.selectable_file(&key("src/support.data")));
        f.app.choose(key("src/.env"), true);
        f.app.choose(key("src/tool.exe"), true);
        f.app.choose_folder(key("src"), true);

        assert!(!f.app.selected(&key("src/.env")));
        assert!(!f.app.selected(&key("src/tool.exe")));
        assert!(f.app.selected(&key("src/support.data")));
        assert!(matches!(
            f.app.selection_source(&key("src/support.data")),
            Some(SelectionSource::FolderRule { include: true, .. })
        ));
    }

    #[test]
    fn include_only_replaces_prior_choices_for_files_and_folder_descendants() {
        let mut f = Fixture::new();
        fs::create_dir(f.root.join("src")).unwrap();
        fs::write(f.root.join("src/a.rs"), "fn a() {}").unwrap();
        fs::write(f.root.join("src/support.data"), "support").unwrap();
        f.load();

        f.app.choose(key("sibling.rs"), true);
        f.app.include_only(&key("src/a.rs"));
        assert_eq!(f.app.selected_keys(), &BTreeSet::from([key("src/a.rs")]));

        f.app.choose(key("sibling.rs"), true);
        f.app.include_only(&key("src"));
        assert_eq!(
            f.app.selected_keys(),
            &BTreeSet::from([key("src/a.rs"), key("src/support.data")])
        );
        assert_eq!(f.app.folder_rule(&key("src")), Some(true));
        assert!(!f.app.inherit);
    }

    #[test]
    fn select_all_eligible_waits_for_complete_discovery_and_excludes_unsafe_rows() {
        let mut f = Fixture::new();
        fs::write(f.root.join(".env"), "SYNTHETIC_NOT_A_SECRET").unwrap();
        fs::write(f.root.join("tool.exe"), "synthetic binary marker").unwrap();
        f.app.load(f.root.clone(), &f.output);
        assert!(!f.app.select_all_eligible());
        f.settle();

        assert!(f.app.select_all_eligible());
        let expected: BTreeSet<_> = f
            .app
            .rows
            .iter()
            .filter(|entry| entry.kind == EntryKind::File && entry.state == EntryState::Admitted)
            .map(|entry| entry.key.clone())
            .collect();
        assert_eq!(f.app.selected_keys(), &expected);
        assert!(!f.app.selected(&key(".env")));
        assert!(!f.app.selected(&key("tool.exe")));
        assert!(matches!(
            f.app.selection_source(&key("main.rs")),
            Some(SelectionSource::ManualFile { include: true })
        ));
    }
}
