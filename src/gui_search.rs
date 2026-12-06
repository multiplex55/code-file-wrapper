//! Repository-search controls and a cached, virtualized results view.
use super::{entry_state_label, format_bytes, reason_label};
use crate::{
    app_controller::Controller,
    catalog::{Entry, EntryKind, EntryState},
    context::RelativeKey,
    detection::LanguageKind,
    search::{self, Excluded, Mode, Query, Results, Scope, Sort, Types},
    search_job::{Action, SearchJob, Target},
};
use eframe::egui;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

const DEBOUNCE: Duration = Duration::from_millis(200);
const SEARCH_ROW_HEIGHT: f32 = 58.0;
const MAX_VISIBLE_DIAGNOSTICS: usize = 32;
const QUERY_ID: &str = "repository-search-query";
const RESULT_FILTER_ID: &str = "repository-search-result-filter";

const LANGUAGES: [LanguageKind; 14] = [
    LanguageKind::Rust,
    LanguageKind::TypeScript,
    LanguageKind::JavaScript,
    LanguageKind::Python,
    LanguageKind::CSharp,
    LanguageKind::FSharp,
    LanguageKind::VisualBasic,
    LanguageKind::Go,
    LanguageKind::Java,
    LanguageKind::C,
    LanguageKind::Cpp,
    LanguageKind::Html,
    LanguageKind::Css,
    LanguageKind::Ruby,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ScopeKind {
    #[default]
    Project,
    Selected,
    Unselected,
    Subtree,
    FileTypes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultRow {
    File(usize),
    Occurrence(usize, usize),
}

#[derive(Default)]
struct ResultProjection {
    revision: Option<search::Revision>,
    filter: String,
    sort: Sort,
    rows: Vec<ResultRow>,
    matching_files: usize,
    eligible_keys: BTreeSet<RelativeKey>,
    excluded_files: usize,
    dirty: bool,
    rebuilds: u64,
    rendered: std::ops::Range<usize>,
}

impl ResultProjection {
    fn invalidate(&mut self) {
        self.dirty = true;
    }

    fn clear(&mut self) {
        self.revision = None;
        self.filter.clear();
        self.rows.clear();
        self.matching_files = 0;
        self.eligible_keys.clear();
        self.excluded_files = 0;
        self.rendered = 0..0;
        self.dirty = true;
    }

    fn prepare(
        &mut self,
        result: &Results,
        filter: &str,
        sort: Sort,
        expanded: &BTreeSet<RelativeKey>,
    ) {
        let filter = filter.trim().to_lowercase();
        if self.dirty
            || self.revision != Some(result.revision)
            || self.filter != filter
            || self.sort != sort
        {
            self.rows.clear();
            self.matching_files = 0;
            self.eligible_keys.clear();
            for (file_index, file) in result.rows.iter().enumerate() {
                if !path_matches_filter(&file.key, &filter) {
                    continue;
                }
                self.matching_files += 1;
                if file.admitted {
                    self.eligible_keys.insert(file.key.clone());
                }
                self.rows.push(ResultRow::File(file_index));
                if expanded.contains(&file.key) {
                    self.rows.extend(file.occurrences.iter().enumerate().map(
                        |(occurrence_index, _)| ResultRow::Occurrence(file_index, occurrence_index),
                    ));
                }
            }
            self.excluded_files = self.matching_files.saturating_sub(self.eligible_keys.len());
            self.revision = Some(result.revision);
            self.filter = filter;
            self.sort = sort;
            self.rebuilds = self.rebuilds.saturating_add(1);
            self.dirty = false;
        }
    }
}

pub(super) struct SearchPreview {
    pub key: RelativeKey,
    pub hit: Option<crate::preview_job::SearchLine>,
}

enum UiAction {
    Toggle(RelativeKey),
    Choose(RelativeKey, bool),
    ChooseFiltered(BTreeSet<RelativeKey>),
    ClearChosen,
    SetExpanded(RelativeKey, bool),
    Apply {
        action: Action,
        keys: BTreeSet<RelativeKey>,
        all_admitted: bool,
    },
    Retry(RelativeKey),
    Preview {
        key: RelativeKey,
        occurrence: Option<usize>,
        admitted: bool,
    },
    CloseInspection,
}

pub(super) struct SearchPanel {
    job: Option<SearchJob>,
    worker_error: Option<String>,
    query_text: String,
    mode: Mode,
    select_excerpts: bool,
    excerpt_radius: usize,
    rebuild_excerpts: bool,
    scope_kind: ScopeKind,
    scope_key: Option<RelativeKey>,
    scope_text: String,
    case_sensitive: bool,
    whole_word: bool,
    extension_text: String,
    languages: BTreeSet<LanguageKind>,
    include_excluded: bool,
    confirm_excluded: bool,
    excluded_acknowledged: bool,
    advanced_open: bool,
    result_filter: String,
    retry_path: String,
    sort: Sort,
    expanded: BTreeSet<RelativeKey>,
    chosen: BTreeSet<RelativeKey>,
    inspected: Option<(RelativeKey, Option<usize>)>,
    projection: ResultProjection,
    query_error: Option<String>,
    runtime_error: Option<String>,
    notice: Option<String>,
    submit_at: Option<Instant>,
    last_project: Option<u64>,
    last_catalog: Option<u64>,
    last_root: Option<crate::publication::Identity>,
    indexed_project: Option<u64>,
    indexed_catalog: Option<u64>,
    indexed_len: usize,
    entry_index: BTreeMap<RelativeKey, usize>,
}

impl SearchPanel {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (job, worker_error) = match SearchJob::new(wake) {
            Ok(job) => (Some(job), None),
            Err(error) => (None, Some(format!("Search worker is unavailable: {error}"))),
        };
        Self {
            job,
            worker_error,
            query_text: String::new(),
            mode: Mode::Content,
            select_excerpts: false,
            excerpt_radius: 20,
            rebuild_excerpts: false,
            scope_kind: ScopeKind::Project,
            scope_key: None,
            scope_text: String::new(),
            case_sensitive: false,
            whole_word: false,
            extension_text: String::new(),
            languages: BTreeSet::new(),
            include_excluded: false,
            confirm_excluded: false,
            excluded_acknowledged: false,
            advanced_open: false,
            result_filter: String::new(),
            retry_path: String::new(),
            sort: Sort::default(),
            expanded: BTreeSet::new(),
            chosen: BTreeSet::new(),
            inspected: None,
            projection: ResultProjection::default(),
            query_error: None,
            runtime_error: None,
            notice: None,
            submit_at: None,
            last_project: None,
            last_catalog: None,
            last_root: None,
            indexed_project: None,
            indexed_catalog: None,
            indexed_len: 0,
            entry_index: BTreeMap::new(),
        }
    }

    pub fn focus_query(&mut self, ctx: &egui::Context, advanced: bool) {
        if advanced {
            self.advanced_open = true;
        }
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(QUERY_ID)));
    }

    pub fn set_subtree_scope(&mut self, key: RelativeKey, controller: &Controller) {
        self.scope_kind = ScopeKind::Subtree;
        self.scope_text = key.as_path().display().to_string();
        self.scope_key = Some(key);
        self.reset_excluded_confirmation();
        self.invalidate_query(Some(controller));
        self.advanced_open = true;
    }

    pub fn cancel(&self) {
        if let Some(job) = &self.job {
            job.cancel();
        }
    }

    /// Poll one coalesced worker update, invalidate stale revisions and submit
    /// only after the modest input debounce and after discovery has settled.
    pub fn poll(&mut self, controller: &Controller, ctx: &egui::Context) {
        let now = Instant::now();
        self.sync_controller(controller, now);

        let stale = self.job.as_mut().is_some_and(|job| job.poll(controller));
        if stale {
            self.clear_result_view();
            self.notice = Some(
                "Search results became stale after the project, catalog, or scoped selection changed; the current query will be refreshed."
                    .into(),
            );
            self.schedule_now_if_valid(controller, now);
        }

        if let Some(deadline) = self.submit_at {
            if now < deadline {
                ctx.request_repaint_after(deadline.saturating_duration_since(now));
            } else if controller.is_scanning() {
                // Retain the due submission; discovery's own wake will repaint.
                ctx.request_repaint_after(Duration::from_millis(120));
            } else {
                self.submit_at = None;
                self.submit(controller);
            }
        }
        if self.job.as_ref().is_some_and(SearchJob::running) {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
    }

    fn sync_controller(&mut self, controller: &Controller, now: Instant) {
        let root = controller.root.as_ref().map(|root| root.identity);
        let initialized = self.last_project.is_some();
        let project_changed = initialized
            && (self.last_project != Some(controller.project_epoch()) || self.last_root != root);
        let catalog_changed = initialized && self.last_catalog != Some(controller.catalog_epoch());

        if project_changed || catalog_changed {
            if let Some(job) = &mut self.job {
                job.clear();
            }
            self.clear_result_view();
            self.runtime_error = None;
            self.notice = if project_changed {
                self.scope_kind = ScopeKind::Project;
                self.scope_key = None;
                self.scope_text.clear();
                self.reset_excluded_confirmation();
                Some("Project changed; search results were invalidated and scope reset to the entire project.".into())
            } else {
                self.reset_excluded_confirmation();
                Some("Catalog changed; search results were invalidated and will be refreshed after discovery.".into())
            };
            self.submit_at = (!self.query_text.trim().is_empty()).then_some(now);
        }

        self.last_project = Some(controller.project_epoch());
        self.last_catalog = Some(controller.catalog_epoch());
        self.last_root = root;

        if self.indexed_project != Some(controller.project_epoch())
            || self.indexed_catalog != Some(controller.catalog_epoch())
            || controller.rows.len() < self.indexed_len
        {
            self.entry_index.clear();
            self.indexed_len = 0;
            self.indexed_project = Some(controller.project_epoch());
            self.indexed_catalog = Some(controller.catalog_epoch());
        }
        for (index, entry) in controller.rows.iter().enumerate().skip(self.indexed_len) {
            self.entry_index.insert(entry.key.clone(), index);
        }
        self.indexed_len = controller.rows.len();

        if self.scope_kind == ScopeKind::Subtree
            && !controller.is_scanning()
            && controller.discovery_complete()
            && self.scope_key.as_ref().is_some_and(|key| {
                !self
                    .entry(controller, key)
                    .is_some_and(|entry| entry.kind == EntryKind::Directory)
            })
        {
            self.scope_key = None;
            self.reset_excluded_confirmation();
            self.invalidate_query(Some(controller));
            self.notice = Some(
                "The chosen search directory is no longer present. Choose another directory or explicitly change scope."
                    .into(),
            );
        }
    }

    fn entry<'a>(&self, controller: &'a Controller, key: &RelativeKey) -> Option<&'a Entry> {
        self.entry_index
            .get(key)
            .and_then(|index| controller.rows.get(*index))
    }

    fn schedule_now_if_valid(&mut self, controller: &Controller, now: Instant) {
        if self.query_text.trim().is_empty() {
            self.submit_at = None;
        } else if self.validated_query(controller).is_ok() {
            self.submit_at = Some(now);
        } else {
            self.submit_at = None;
        }
    }

    fn invalidate_query(&mut self, controller: Option<&Controller>) {
        if let Some(job) = &mut self.job {
            job.clear();
        }
        self.clear_result_view();
        self.runtime_error = None;
        self.notice = None;
        self.submit_at = None;
        self.query_error = None;
        if self.query_text.trim().is_empty() {
            return;
        }
        if let Some(controller) = controller {
            match self.validated_query(controller) {
                Ok(()) => self.submit_at = Some(Instant::now() + DEBOUNCE),
                Err(error) => self.query_error = Some(error),
            }
        } else {
            self.submit_at = Some(Instant::now() + DEBOUNCE);
        }
    }

    fn clear_result_view(&mut self) {
        self.chosen.clear();
        self.expanded.clear();
        self.inspected = None;
        self.projection.clear();
    }

    fn clear_query(&mut self) {
        self.query_text.clear();
        self.invalidate_query(None);
    }

    fn reset_excluded_confirmation(&mut self) {
        self.include_excluded = false;
        self.confirm_excluded = false;
        self.excluded_acknowledged = false;
    }

    fn scope(&self, types: &Types, controller: &Controller) -> Result<Scope, String> {
        match self.scope_kind {
            ScopeKind::Project => Ok(Scope::Project),
            ScopeKind::Selected => Ok(Scope::Selected),
            ScopeKind::Unselected => Ok(Scope::Unselected),
            ScopeKind::Subtree => {
                let key = self.scope_key.as_ref().ok_or_else(|| {
                    "Choose a valid root-relative directory or explicitly change the search scope.".to_owned()
                })?;
                if !self
                    .entry(controller, key)
                    .is_some_and(|entry| entry.kind == EntryKind::Directory)
                {
                    return Err(
                        "Choose a currently known project directory for the subtree scope.".into(),
                    );
                }
                Ok(Scope::Subtree(key.clone()))
            }
            ScopeKind::FileTypes => {
                if types.extensions.is_empty() && types.languages.is_empty() {
                    Err("Choose at least one extension or language for the file-type scope.".into())
                } else {
                    Ok(Scope::FileTypes(types.clone()))
                }
            }
        }
    }

    fn types(&self) -> Types {
        let extensions = self
            .extension_text
            .split(',')
            .map(str::trim)
            .filter(|extension| !extension.is_empty())
            .map(|extension| {
                if extension.eq_ignore_ascii_case("<none>") {
                    OsString::new()
                } else {
                    OsString::from(extension.trim_start_matches('.'))
                }
            })
            .collect();
        Types {
            extensions,
            languages: self.languages.iter().copied().collect(),
        }
    }

    fn query(&self, controller: &Controller, with_excluded: bool) -> Result<Query, String> {
        let types = self.types();
        let scope = self.scope(&types, controller)?;
        let mut query = Query {
            text: self.query_text.clone(),
            mode: self.mode,
            case_sensitive: self.case_sensitive,
            whole_word: self.whole_word,
            scope,
            types,
            excluded: None,
        };
        if with_excluded && self.include_excluded {
            query.excluded = Some(self.excluded_scope(controller, &query));
        }
        Ok(query)
    }

    fn excluded_scope(&self, controller: &Controller, query: &Query) -> Excluded {
        if let Scope::Subtree(key) = &query.scope {
            // The core reports known pruned/unreadable roots but never expands
            // them; this is a scoped override, not a recursive bypass.
            return Excluded::Subtree(key.clone());
        }

        let candidates: BTreeSet<_> = controller
            .rows
            .iter()
            .filter(|entry| {
                (entry.kind == EntryKind::File && entry.state == EntryState::Excluded)
                    || (entry.kind == EntryKind::Directory && entry.state == EntryState::Pruned)
            })
            .map(|entry| entry.key.clone())
            .collect();
        let mut scoped = query.clone();
        scoped.excluded = Some(Excluded::Keys(candidates.clone()));
        let keys = controller
            .rows
            .iter()
            .filter(|entry| candidates.contains(&entry.key))
            .filter(|entry| scoped.includes(entry, controller.selected(&entry.key)))
            .map(|entry| entry.key.clone())
            .collect();
        Excluded::Keys(keys)
    }

    fn validated_query(&self, controller: &Controller) -> Result<(), String> {
        let query = self.query(controller, false)?;
        query.compile().map(|_| ())
    }

    fn submit(&mut self, controller: &Controller) {
        self.query_error = None;
        self.runtime_error = None;
        let query = match self.query(controller, true) {
            Ok(query) => query,
            Err(error) => {
                self.query_error = Some(error);
                return;
            }
        };
        if query.text.trim().is_empty() {
            if let Some(job) = &mut self.job {
                job.clear();
            }
            return;
        }
        if let Err(error) = query.compile() {
            self.query_error = Some(error);
            return;
        }
        let submitted = match &mut self.job {
            Some(job) => job.submit(controller, query),
            None => {
                self.runtime_error = self.worker_error.clone();
                return;
            }
        };
        match submitted {
            Ok(true) => {
                self.notice = None;
                self.query_error = None;
            }
            Ok(false) => self.clear_result_view(),
            Err(error) => self.runtime_error = Some(error),
        }
    }

    pub fn escape(&mut self, ctx: &egui::Context) -> bool {
        let focused = ctx.memory(|memory| memory.focused());
        if self.confirm_excluded {
            self.confirm_excluded = false;
            self.excluded_acknowledged = false;
            return true;
        }
        if focused == Some(egui::Id::new(RESULT_FILTER_ID)) && !self.result_filter.is_empty() {
            self.result_filter.clear();
            self.projection.invalidate();
            return true;
        }
        if focused == Some(egui::Id::new(QUERY_ID)) && !self.query_text.is_empty() {
            self.clear_query();
            return true;
        }
        false
    }

    pub fn escape_unfocused(&mut self) -> bool {
        if !self.active() {
            return false;
        }
        self.clear_query();
        true
    }

    fn active(&self) -> bool {
        !self.query_text.is_empty()
            || self.job.as_ref().is_some_and(SearchJob::running)
            || self.confirm_excluded
    }

    fn scope_label(&self, controller: &Controller) -> String {
        match self.scope_kind {
            ScopeKind::Project => "Entire eligible project".into(),
            ScopeKind::Selected => {
                format!("Selected files ({})", controller.selection_count())
            }
            ScopeKind::Unselected => {
                format!(
                    "Unselected files ({} currently eligible)",
                    controller
                        .counts
                        .admitted_files
                        .saturating_sub(controller.selection_count())
                )
            }
            ScopeKind::Subtree => self.scope_key.as_ref().map_or_else(
                || "Chosen subtree (select a directory)".into(),
                |key| format!("Subtree: {}", key.as_path().display()),
            ),
            ScopeKind::FileTypes => {
                let filter = type_filter_label(&self.types());
                format!("Specific file types ({filter})")
            }
        }
    }

    pub fn show_bar(
        &mut self,
        ui: &mut egui::Ui,
        controller: &Controller,
        ctx: &egui::Context,
    ) -> bool {
        let mut changed = false;
        let mut search_now = false;
        ui.heading("Repository search");
        ui.label(format!(
            "{} · {} · search itself never changes package selection.",
            mode_label(self.mode),
            self.scope_label(controller)
        ));
        ui.horizontal(|ui| {
            let query_width = (ui.available_width() - 250.0).max(120.0);
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.query_text)
                    .id(egui::Id::new(QUERY_ID))
                    .hint_text("Search content, filenames, paths, or a regular expression")
                    .desired_width(query_width),
            );
            changed |= response.changed();
            if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                search_now = true;
            }
            if ui
                .add_enabled(
                    !self.query_text.trim().is_empty() && self.query_error.is_none(),
                    egui::Button::new("Search now"),
                )
                .clicked()
            {
                search_now = true;
            }
            if ui
                .add_enabled(!self.query_text.is_empty(), egui::Button::new("Clear"))
                .clicked()
            {
                self.query_text.clear();
                changed = true;
            }
            if self.job.as_ref().is_some_and(SearchJob::running)
                && ui.button("Cancel search").clicked()
            {
                self.cancel();
                self.notice =
                    Some("Cancelling search; any returned rows will be marked partial.".into());
            }
        });

        ui.horizontal_wrapped(|ui| {
            let previous_mode = self.mode;
            egui::ComboBox::from_id_salt("repository-search-mode")
                .selected_text(mode_label(self.mode))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.mode, Mode::Content, "Literal content")
                        .on_hover_text("A normal literal query, including spaces, is one phrase.");
                    ui.selectable_value(&mut self.mode, Mode::Phrase, "Exact phrase");
                    ui.selectable_value(&mut self.mode, Mode::Filename, "Filename");
                    ui.selectable_value(&mut self.mode, Mode::Path, "Relative path");
                    ui.selectable_value(&mut self.mode, Mode::Regex, "Regular expression");
                    ui.selectable_value(
                        &mut self.mode,
                        Mode::Symbol,
                        "Rust declaration / identifier",
                    );
                    ui.selectable_value(&mut self.mode, Mode::AllTerms, "All terms");
                    ui.selectable_value(&mut self.mode, Mode::AnyTerm, "Any term");
                });
            changed |= previous_mode != self.mode;

            let previous_scope = self.scope_kind;
            egui::ComboBox::from_id_salt("repository-search-scope")
                .selected_text(scope_kind_label(self.scope_kind))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.scope_kind, ScopeKind::Project, "Entire project");
                    ui.selectable_value(
                        &mut self.scope_kind,
                        ScopeKind::Selected,
                        "Selected files",
                    );
                    ui.selectable_value(
                        &mut self.scope_kind,
                        ScopeKind::Unselected,
                        "Unselected files",
                    );
                    ui.selectable_value(&mut self.scope_kind, ScopeKind::Subtree, "Chosen subtree");
                    ui.selectable_value(
                        &mut self.scope_kind,
                        ScopeKind::FileTypes,
                        "Specific file types",
                    );
                });
            if previous_scope != self.scope_kind {
                self.reset_excluded_confirmation();
                changed = true;
            }
            ui.label(format!("Scope: {}", self.scope_label(controller)));
            if let Some(job) = self.job.as_ref().filter(|job| job.running()) {
                let progress = job.progress();
                ui.spinner();
                ui.label(format!(
                    "Searching {}/{} · {} matches · {} skipped",
                    progress.examined,
                    progress.candidates,
                    progress.matching_files,
                    progress.skipped
                ));
            }
            if ui
                .selectable_label(self.advanced_open, "Advanced filters")
                .clicked()
            {
                self.advanced_open = !self.advanced_open;
            }
        });

        if self.scope_kind == ScopeKind::Subtree {
            ui.horizontal(|ui| {
                ui.label("Root-relative directory");
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.scope_text)
                        .hint_text("src or src/module")
                        .desired_width(f32::INFINITY),
                );
                if response.changed() {
                    let trimmed = self.scope_text.trim();
                    let next = (!trimmed.is_empty())
                        .then(|| RelativeKey::new(Path::new(trimmed)).ok())
                        .flatten();
                    if next != self.scope_key {
                        self.scope_key = next;
                        self.reset_excluded_confirmation();
                    }
                    changed = true;
                }
            });
        }

        if self.advanced_open {
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(150.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        changed |= ui
                            .checkbox(&mut self.case_sensitive, "Case sensitive")
                            .changed();
                        changed |= ui.checkbox(&mut self.whole_word, "Whole word").changed();
                        if matches!(self.mode, Mode::AllTerms | Mode::AnyTerm) {
                            ui.label(if self.mode == Mode::AllTerms {
                                "Every distinct term must occur (all terms)."
                            } else {
                                "Any distinct term may occur (any term)."
                            });
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Extensions");
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut self.extension_text)
                                .hint_text("rs, toml, <none>")
                                .desired_width(220.0),
                        );
                        changed |= response.changed();
                        ui.label("Literal extensions only (dots optional); use <none> for extensionless files.");
                    });
                    ui.label(
                        "Extension and language filters are combined (AND); values within each filter are alternatives.",
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Languages:");
                        for language in LANGUAGES {
                            let mut enabled = self.languages.contains(&language);
                            if ui.checkbox(&mut enabled, language.label()).changed() {
                                if enabled {
                                    self.languages.insert(language);
                                } else {
                                    self.languages.remove(&language);
                                }
                                changed = true;
                            }
                        }
                    });
                    if self.scope_kind == ScopeKind::FileTypes
                        && self.types().extensions.is_empty()
                        && self.types().languages.is_empty()
                    {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            "Specific file types requires an extension or language filter.",
                        );
                    }
                    self.excluded_confirmation_ui(ui, controller, &mut changed);
                });
        }

        if changed {
            self.invalidate_query(Some(controller));
        }
        if search_now && self.query_error.is_none() && !self.query_text.trim().is_empty() {
            self.submit_at = Some(Instant::now());
            ctx.request_repaint();
        }
        if let Some(error) = self.query_error.as_ref() {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("Search error: {error}"),
            );
        }
        if let Some(error) = self.runtime_error.as_ref() {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if let Some(error) = self.worker_error.as_ref() {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if let Some(notice) = self.notice.as_ref() {
            ui.colored_label(ui.visuals().warn_fg_color, notice);
        }
        if changed && self.submit_at.is_some() {
            ctx.request_repaint_after(DEBOUNCE);
        }
        changed || search_now
    }

    fn excluded_confirmation_ui(
        &mut self,
        ui: &mut egui::Ui,
        controller: &Controller,
        changed: &mut bool,
    ) {
        if self.include_excluded {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!(
                        "Scoped excluded search confirmed for {}. Excluded hits remain search-only.",
                        self.scope_label(controller)
                    ),
                );
                if ui.button("Stop searching excluded files").clicked() {
                    self.reset_excluded_confirmation();
                    *changed = true;
                }
            });
            return;
        }

        if !self.confirm_excluded {
            if ui
                .button("Search known excluded files in this scope…")
                .clicked()
            {
                self.confirm_excluded = true;
                self.excluded_acknowledged = false;
            }
            return;
        }

        ui.group(|ui| {
            ui.strong(format!(
                "Confirm excluded-content search — {}",
                self.scope_label(controller)
            ));
            ui.label(
                "Only currently known, non-protected excluded files in this scope may be searched. Git internals, protected paths, artifacts and unsafe paths remain blocked. Pruned directories are not traversed; any known pruned roots are reported as unsearched. Matches cannot be added to the package.",
            );
            ui.checkbox(
                &mut self.excluded_acknowledged,
                "I understand this is search-only and may be incomplete.",
            );
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        self.excluded_acknowledged,
                        egui::Button::new("Confirm scoped excluded search"),
                    )
                    .clicked()
                {
                    self.include_excluded = true;
                    self.confirm_excluded = false;
                    self.excluded_acknowledged = false;
                    *changed = true;
                }
                if ui.button("Cancel").clicked() {
                    self.confirm_excluded = false;
                    self.excluded_acknowledged = false;
                }
            });
        });
    }

    pub fn results_ui(
        &mut self,
        ui: &mut egui::Ui,
        controller: &mut Controller,
    ) -> Option<SearchPreview> {
        ui.heading("Search results");
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.select_excerpts, "Select match excerpts instead of whole files");
            if self.select_excerpts {
                ui.add(egui::DragValue::new(&mut self.excerpt_radius).range(0..=1000).suffix(" lines on each side"));
                ui.checkbox(&mut self.rebuild_excerpts, "Rebuild existing excerpts")
                    .on_hover_text("Refresh and rerun the query, then Add to replace stored ranges with these results rather than merging. Uncheck excerpt selection and Add to convert to whole current files.");
            }
        });
        if let Some(key) = controller.unavailable_excerpt().cloned() {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "Unavailable excerpt: {}. Restore and refresh, or discard it.",
                    key.as_path().display()
                ));
                if ui.button("Discard unavailable excerpt").clicked() {
                    controller.discard_unavailable_excerpt(&key);
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Scope: {}", self.scope_label(controller)));
            ui.label(format!("Mode: {}", mode_label(self.mode)));
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.result_filter)
                    .id(egui::Id::new(RESULT_FILTER_ID))
                    .hint_text("Filter result paths (view only)")
                    .desired_width(220.0),
            );
            if response.changed() {
                self.projection.invalidate();
            }
            let previous_sort = self.sort;
            egui::ComboBox::from_id_salt("repository-search-sort")
                .selected_text(sort_label(self.sort))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.sort, Sort::Relevance, "Relevance");
                    ui.selectable_value(&mut self.sort, Sort::Filename, "Filename");
                    ui.selectable_value(&mut self.sort, Sort::Path, "Relative path");
                    ui.selectable_value(&mut self.sort, Sort::Count, "Match count");
                    ui.selectable_value(&mut self.sort, Sort::Size, "File size");
                });
            if previous_sort != self.sort {
                if let Some(job) = &mut self.job {
                    job.set_sort(self.sort);
                }
                self.projection.invalidate();
            }
        });
        ui.label("The result filter changes this view only. Search actions use the result model, including offscreen rows.");
        if self.sort == Sort::Relevance {
            ui.weak("Relevance: Rust declaration count, exact filename match, matched-term coverage, then match count; stable path tie-breaker.");
        }

        if let Some(error) = self.query_error.as_ref() {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("Search error: {error}"),
            );
        }
        if let Some(error) = self.runtime_error.as_ref() {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if let Some(notice) = self.notice.as_ref() {
            ui.colored_label(ui.visuals().warn_fg_color, notice);
        }

        if let Some(job) = &self.job {
            if job.running() {
                let progress = job.progress();
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(format!(
                        "Searching {}/{} candidates · {} matching files · {} skipped so far.",
                        progress.examined,
                        progress.candidates,
                        progress.matching_files,
                        progress.skipped
                    ));
                    if ui.button("Cancel").clicked() {
                        job.cancel();
                        self.notice =
                            Some("Cancelling search; results will be marked partial.".into());
                    }
                });
                return None;
            }
        }

        let result_revision = self
            .job
            .as_ref()
            .and_then(|job| job.results(controller))
            .map(|result| result.revision);
        if result_revision.is_some_and(|revision| self.projection.revision != Some(revision)) {
            self.chosen.clear();
            self.expanded.clear();
            self.inspected = None;
            self.projection.invalidate();
        }

        let Some(job) = self.job.as_ref() else {
            ui.label("Repository search worker is unavailable.");
            return None;
        };
        let Some(result) = job.results(controller) else {
            if self.query_text.trim().is_empty() {
                ui.label("Enter a query. An empty query has no active search and leaves selection unchanged.");
            } else if self.submit_at.is_some() {
                ui.label(
                    "Search will start after a short typing pause and when discovery is settled.",
                );
            } else if self.query_error.is_none() && self.runtime_error.is_none() {
                ui.label("No current results. Use Search now or edit the query.");
            }
            return None;
        };

        let filter = self.result_filter.trim().to_lowercase();
        self.projection
            .prepare(result, &self.result_filter, self.sort, &self.expanded);
        let filtered_count = self.projection.matching_files;
        let excluded_count = self.projection.excluded_files;
        let filtered_keys = &self.projection.eligible_keys;
        let bulk_ready = result.complete()
            && !result.single_file_retry
            && controller.discovery_complete()
            && !controller.is_scanning();
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{} filtered matching file(s): {} eligible for selection, {} excluded/search-only.",
                filtered_count,
                filtered_keys.len(),
                excluded_count
            ));
            if !bulk_ready {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "Bulk actions and replacement require a complete, fresh full-query result.",
                );
            }
        });

        let mut actions = Vec::new();
        ui.horizontal_wrapped(|ui| {
            let choose_label = format!("Choose all {} filtered eligible", filtered_keys.len());
            if ui
                .add_enabled(
                    bulk_ready && !filtered_keys.is_empty(),
                    egui::Button::new(choose_label),
                )
                .clicked()
            {
                actions.push(UiAction::ChooseFiltered((*filtered_keys).clone()));
            }
            if ui
                .add_enabled(!self.chosen.is_empty(), egui::Button::new("Clear chosen"))
                .clicked()
            {
                actions.push(UiAction::ClearChosen);
            }
            let chosen_count = self.chosen.len();
            for (label, action) in [
                (format!("Add chosen ({chosen_count})"), Action::Add),
                (format!("Remove chosen ({chosen_count})"), Action::Remove),
                (
                    format!("Replace with chosen ({chosen_count})"),
                    Action::Replace,
                ),
            ] {
                if ui
                    .add_enabled(bulk_ready && chosen_count > 0, egui::Button::new(label))
                    .clicked()
                {
                    actions.push(UiAction::Apply {
                        action,
                        keys: self.chosen.clone(),
                        all_admitted: false,
                    });
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            let all_target = filter.is_empty();
            let suffix = if all_target {
                format!("all eligible ({})", filtered_keys.len())
            } else {
                format!("filtered ({})", filtered_keys.len())
            };
            for (verb, action) in [
                ("Add", Action::Add),
                ("Remove", Action::Remove),
                ("Replace selection with", Action::Replace),
            ] {
                let label = format!("{verb} {suffix}");
                if ui
                    .add_enabled(
                        bulk_ready && !filtered_keys.is_empty(),
                        egui::Button::new(label),
                    )
                    .on_hover_text(
                        "Applies to the complete result model, including matching rows outside the visible scroll area.",
                    )
                    .clicked()
                {
                    actions.push(UiAction::Apply {
                        action,
                        keys: (*filtered_keys).clone(),
                        all_admitted: all_target,
                    });
                }
            }
        });

        self.render_completeness(ui, result, &mut actions);
        if !result.single_file_retry {
            ui.collapsing("Retry a large file by exact path", |ui| {
                ui.label(format!(
                    "Use a root-relative file path in the current search scope. The file does not need to appear in the diagnostic sample. This runs a separate search up to {}.",
                    format_bytes(search::RETRY_LIMIT as u64)
                ));
                if matches!(self.mode, Mode::Filename | Mode::Path) {
                    ui.weak("Above the read bound, filename/path search checks the AI text header and the last 8 KiB for a legacy wrapper footer. Long trailing instructions can hide a legacy footer; known artifacts remain excluded.");
                }
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.retry_path).hint_text("src/large.txt"));
                    let key = parse_retry_key(&self.retry_path);
                    if ui.add_enabled(key.is_some(), egui::Button::new("Retry this file only")).clicked() {
                        if let Some(key) = key {
                            actions.push(UiAction::Retry(key));
                        }
                    }
                });
            });
        }
        Self::render_inspection(&self.inspected, ui, result, &mut actions);
        let projected_rows = &self.projection.rows;
        if projected_rows.is_empty() {
            if result.rows.is_empty() {
                ui.label("No files matched this query.");
            } else {
                ui.label("No result paths match the result-view filter.");
            }
        } else {
            let controller_ref: &Controller = controller;
            let chosen = &self.chosen;
            let result_revision = result.revision;
            let range = egui::ScrollArea::vertical()
                .id_salt((
                    "repository-search-results",
                    result_revision.project,
                    result_revision.query,
                ))
                .auto_shrink([false, false])
                .show_rows(ui, SEARCH_ROW_HEIGHT, projected_rows.len(), |ui, range| {
                    let rendered = range.clone();
                    for index in range {
                        match projected_rows[index] {
                            ResultRow::File(file_index) => {
                                let row = &result.rows[file_index];
                                let entry = self
                                    .entry_index
                                    .get(&row.key)
                                    .and_then(|entry_index| controller_ref.rows.get(*entry_index));
                                render_file_row(
                                    ui,
                                    row,
                                    entry,
                                    controller_ref,
                                    chosen,
                                    &self.expanded,
                                    result_revision,
                                    &mut actions,
                                );
                            }
                            ResultRow::Occurrence(file_index, occurrence_index) => {
                                let row = &result.rows[file_index];
                                let Some(occurrence) = row.occurrences.get(occurrence_index) else {
                                    continue;
                                };
                                render_occurrence_row(
                                    ui,
                                    row,
                                    occurrence,
                                    occurrence_index,
                                    result_revision,
                                    &mut actions,
                                );
                            }
                        }
                    }
                    rendered
                });
            self.projection.rendered = range.inner;
        }

        if result.rows.is_empty() && result.progress.skipped == 0 && result.complete() {
            ui.label("Search completed with no matches; selection was not changed.");
        }
        let mut preview = None;
        self.apply_ui_actions(controller, actions, &mut preview);
        preview
    }

    fn render_completeness(
        &self,
        ui: &mut egui::Ui,
        result: &Results,
        actions: &mut Vec<UiAction>,
    ) {
        if let Some(error) = result.error.as_deref() {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("Search worker error: {}", truncate_text(error, 240)),
            );
        }
        if result.complete() && !result.single_file_retry {
            ui.label(format!(
                "Complete search · {} file(s) matched · {} candidate(s) examined.",
                result.rows.len(),
                result.progress.examined
            ));
        } else if result.single_file_retry {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!(
                    "One-file retry only (at most {} searched). This is not a complete full-query result; bulk actions and replacement are disabled. Source preview remains bounded to its {} prefix.",
                    format_bytes(search::RETRY_LIMIT as u64),
                    format_bytes(search::FILE_LIMIT as u64)
                ),
            );
        } else {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Partial search. Skipped, capped, interrupted, or undiscovered content is not a no-match.",
            );
        }
        if !result.discovery_complete {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Catalog discovery was incomplete; only currently known entries were searched.",
            );
        }
        if result.capped {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!(
                    "Search reached a candidate, result, or byte cap (candidate limit {}). Results are partial.",
                    search::CANDIDATE_LIMIT
                ),
            );
        }
        if result.interrupted {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Search was cancelled or interrupted; displayed matches are partial.",
            );
        }
        if result.progress.skipped > 0 {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!(
                    "{} path(s) were skipped; inspect the bounded diagnostics below. Skipped paths were not treated as having no match.",
                    result.progress.skipped
                ),
            );
        }
        if self.include_excluded {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Scoped excluded search is active. Excluded hits are search-only; pruned directories are not recursively scanned.",
            );
        }
        if !result.diagnostics.is_empty() {
            ui.collapsing(
                format!("Search limits and skipped paths ({})", result.progress.skipped),
                |ui| {
                    for diagnostic in result.diagnostics.iter().take(MAX_VISIBLE_DIAGNOSTICS) {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(diagnostic.key.as_path().display().to_string());
                            if diagnostic.reason == search::Skip::TooLarge {
                                ui.label(format!(
                                    "file exceeded the {} default per-file search bound",
                                    format_bytes(search::FILE_LIMIT as u64)
                                ));
                            } else {
                                ui.label(skip_label(diagnostic.reason));
                            }
                            if diagnostic.reason == search::Skip::TooLarge
                                && !result.single_file_retry
                                && ui
                                    .small_button(format!(
                                        "Retry this file only (up to {})",
                                        format_bytes(search::RETRY_LIMIT as u64)
                                    ))
                                    .clicked()
                            {
                                actions.push(UiAction::Retry(diagnostic.key.clone()));
                            }
                        });
                        if let Some(detail) = diagnostic.detail.as_deref() {
                            ui.weak(truncate_text(detail, 240));
                        }
                    }
                    if result.diagnostics.len() > MAX_VISIBLE_DIAGNOSTICS {
                        ui.label(format!(
                            "Showing {MAX_VISIBLE_DIAGNOSTICS} of {} retained diagnostics; the worker retains a bounded sample.",
                            result.diagnostics.len()
                        ));
                    }
                    if result.progress.skipped > result.diagnostics.len() {
                        ui.label(format!(
                            "{} additional skipped path(s) are not in the retained diagnostic sample.",
                            result.progress.skipped - result.diagnostics.len()
                        ));
                    }
                },
            );
        }
    }

    fn render_inspection(
        inspected: &Option<(RelativeKey, Option<usize>)>,
        ui: &mut egui::Ui,
        result: &Results,
        actions: &mut Vec<UiAction>,
    ) {
        let Some((key, occurrence_index)) = inspected.as_ref() else {
            return;
        };
        let Some(row) = result.rows.iter().find(|row| &row.key == key) else {
            return;
        };
        ui.group(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!(
                    "Excluded search-only match · {}",
                    key.as_path().display()
                ));
                if ui.small_button("Close snippet").clicked() {
                    actions.push(UiAction::CloseInspection);
                }
            });
            let snippet_index = occurrence_index.unwrap_or(0);
            if let Some(occurrence) = row.occurrences.get(snippet_index) {
                ui.label(occurrence.line.map_or_else(
                    || "Filename/path match — no original source line.".into(),
                    |line| format!("Original source line {line}."),
                ));
                ui.add(
                    egui::Label::new(highlighted_snippet(ui, occurrence))
                        .truncate()
                        .sense(egui::Sense::click()),
                );
            }
            ui.label(
                "The admitted-source preview cannot open excluded files. This bounded search snippet is shown without changing eligibility or package selection.",
            );
        });
    }

    fn apply_ui_actions(
        &mut self,
        controller: &mut Controller,
        actions: Vec<UiAction>,
        preview: &mut Option<SearchPreview>,
    ) {
        for action in actions {
            match action {
                UiAction::Toggle(key) => {
                    let keys = BTreeSet::from([key]);
                    self.apply_selection_action(controller, Action::Toggle, keys, false);
                }
                UiAction::Choose(key, include) => {
                    if include {
                        self.chosen.insert(key);
                    } else {
                        self.chosen.remove(&key);
                    }
                }
                UiAction::ChooseFiltered(keys) => self.chosen = keys,
                UiAction::ClearChosen => self.chosen.clear(),
                UiAction::SetExpanded(key, expanded) => {
                    if expanded {
                        self.expanded.insert(key);
                    } else {
                        self.expanded.remove(&key);
                    }
                    self.projection.invalidate();
                }
                UiAction::Apply {
                    action,
                    keys,
                    all_admitted,
                } => self.apply_selection_action(controller, action, keys, all_admitted),
                UiAction::Retry(key) => {
                    let retry = self
                        .job
                        .as_mut()
                        .map(|job| job.retry_file(controller, &key));
                    match retry {
                        Some(Ok(())) => {
                            self.clear_result_view();
                            self.notice = Some(format!(
                                "Retrying {} as a separate, bounded one-file search; the prior full-query result is not merged.",
                                key.as_path().display()
                            ));
                        }
                        Some(Err(error)) => self.notice = Some(error),
                        None => {}
                    }
                }
                UiAction::Preview {
                    key,
                    occurrence,
                    admitted,
                } => {
                    if admitted {
                        let target = self
                            .job
                            .as_ref()
                            .and_then(|job| job.preview_target(controller, &key, occurrence));
                        if let Some((key, hit)) = target {
                            *preview = Some(SearchPreview { key, hit });
                        } else {
                            self.notice =
                                Some("This search result is stale; refresh the search before previewing it.".into());
                        }
                    } else {
                        self.inspected = Some((key, occurrence));
                    }
                }
                UiAction::CloseInspection => self.inspected = None,
            }
        }
    }

    fn apply_selection_action(
        &mut self,
        controller: &mut Controller,
        action: Action,
        keys: BTreeSet<RelativeKey>,
        all_admitted: bool,
    ) {
        let Some(job) = &self.job else {
            return;
        };
        let target = if all_admitted {
            Target::AllAdmitted
        } else {
            Target::Chosen(&keys)
        };
        let radius = self.select_excerpts.then_some(self.excerpt_radius);
        match job.apply_coverage(controller, action, target, radius, self.rebuild_excerpts) {
            Ok(count) => {
                let verb = match action {
                    Action::Add => "Added",
                    Action::Remove => "Removed",
                    Action::Toggle => "Toggled",
                    Action::Replace => "Replaced selection with",
                };
                self.notice = Some(format!(
                    "{verb} {count} eligible matching file(s). Search itself does not change selection."
                ));
                self.rebuild_excerpts = false;
            }
            Err(error) => self.notice = Some(error.into()),
        }
    }
}

fn parse_retry_key(text: &str) -> Option<RelativeKey> {
    RelativeKey::new(Path::new(text)).ok()
}

fn mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Content => "Literal content",
        Mode::Phrase => "Exact phrase",
        Mode::Filename => "Filename",
        Mode::Path => "Relative path",
        Mode::Regex => "Regular expression",
        Mode::Symbol => "Rust declaration / identifier",
        Mode::AllTerms => "All terms",
        Mode::AnyTerm => "Any term",
    }
}

fn scope_kind_label(scope: ScopeKind) -> &'static str {
    match scope {
        ScopeKind::Project => "Entire project",
        ScopeKind::Selected => "Selected files",
        ScopeKind::Unselected => "Unselected files",
        ScopeKind::Subtree => "Chosen subtree",
        ScopeKind::FileTypes => "Specific file types",
    }
}

fn sort_label(sort: Sort) -> &'static str {
    match sort {
        Sort::Relevance => "Relevance",
        Sort::Filename => "Filename",
        Sort::Path => "Relative path",
        Sort::Count => "Match count",
        Sort::Size => "File size",
    }
}

fn type_filter_label(types: &Types) -> String {
    let mut parts = Vec::new();
    if !types.extensions.is_empty() {
        parts.push(format!(
            "extensions {}",
            types
                .extensions
                .iter()
                .map(|extension| {
                    if extension.is_empty() {
                        "<none>".to_owned()
                    } else {
                        extension.to_string_lossy().into_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !types.languages.is_empty() {
        parts.push(format!(
            "languages {}",
            types
                .languages
                .iter()
                .map(|language| language.label())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if parts.is_empty() {
        "no type filter".into()
    } else {
        parts.join(" and ")
    }
}

fn path_matches_filter(key: &RelativeKey, filter: &str) -> bool {
    filter.is_empty()
        || key
            .as_path()
            .to_string_lossy()
            .to_lowercase()
            .contains(filter)
}

fn result_type(row: &search::FileMatch) -> String {
    let extension = row.key.as_path().extension().map_or_else(
        || "Extensionless".to_owned(),
        |extension| format!(".{}", extension.to_string_lossy()),
    );
    row.language.map_or(extension.clone(), |language| {
        format!("{extension} · {}", language.label())
    })
}

fn result_selection_label(
    controller: &Controller,
    key: &RelativeKey,
    revision: search::Revision,
) -> String {
    if !controller.selected(key) {
        "Not in package".into()
    } else if controller
        .search_choice(key)
        .is_some_and(|(source_revision, _)| source_revision == revision)
    {
        "Selected via this search".into()
    } else {
        "Already selected in package".into()
    }
}

// Keep row rendering's model, view and action inputs explicit; a one-use
// context bundle would obscure rather than simplify this bounded renderer.
#[allow(clippy::too_many_arguments)]
fn render_file_row(
    ui: &mut egui::Ui,
    row: &search::FileMatch,
    entry: Option<&Entry>,
    controller: &Controller,
    chosen: &BTreeSet<RelativeKey>,
    expanded_rows: &BTreeSet<RelativeKey>,
    revision: search::Revision,
    actions: &mut Vec<UiAction>,
) {
    let width = ui.available_width();
    let row_id = egui::Id::new((
        "repository-search-file",
        revision.project,
        revision.query,
        row.key.as_path(),
    ));
    ui.push_id(row_id, |ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(width, SEARCH_ROW_HEIGHT),
            egui::Layout::top_down(egui::Align::Min),
            |row_ui| {
                row_ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                row_ui.horizontal(|ui| {
                    let expanded = ui.small_button(if row.occurrences.is_empty() {
                        "·"
                    } else if expanded_rows.contains(&row.key) {
                        "▾"
                    } else {
                        "▸"
                    });
                    if expanded.clicked() && !row.occurrences.is_empty() {
                        actions.push(UiAction::SetExpanded(
                            row.key.clone(),
                            !expanded_rows.contains(&row.key),
                        ));
                    }
                    let mut is_chosen = chosen.contains(&row.key);
                    if ui
                        .add_enabled(
                            row.admitted,
                            egui::Checkbox::new(&mut is_chosen, "Choose"),
                        )
                        .changed()
                    {
                        actions.push(UiAction::Choose(row.key.clone(), is_chosen));
                    }
                    if row.admitted {
                        let mut selected = controller.selected(&row.key);
                        if ui
                            .checkbox(&mut selected, "In package")
                            .changed()
                        {
                            actions.push(UiAction::Toggle(row.key.clone()));
                        }
                    } else {
                        ui.weak("Search-only");
                    }
                    let path = row.key.as_path().display().to_string();
                    let path_response = ui.add(
                        egui::Label::new(path.as_str())
                            .truncate()
                            .sense(egui::Sense::click()),
                    );
                    if path_response.clicked() {
                        actions.push(UiAction::Preview {
                            key: row.key.clone(),
                            occurrence: None,
                            admitted: row.admitted,
                        });
                    }
                    path_response.on_hover_text(path);
                });
                row_ui.horizontal_wrapped(|ui| {
                    ui.weak(format!(
                        "{} · {} · {} match(es) · {}",
                        row.symbol_label.map_or_else(|| result_type(row), |label| format!("{} · {label}", result_type(row))),
                        format_bytes(row.bytes),
                        row.match_count,
                        if row.admitted {
                            format!(
                                "{} · {} · {}",
                                result_selection_label(controller, &row.key, revision),
                                match controller.excerpt(&row.key) {
                                    Some(crate::context::Coverage::Excerpts { revision, lines }) => {
                                        if row.fingerprint.is_some_and(|current| revision.0 != current) {
                                            format!("Stale excerpts ({} ranges)", lines.len())
                                        } else {
                                            format!("Excerpt coverage ({} ranges)", lines.len())
                                        }
                                    }
                                    _ => "Full-file coverage".into(),
                                },
                                controller.detail_description(&row.key)
                            )
                        } else {
                            let exclusion = entry.map_or_else(
                                || "excluded".to_owned(),
                                |entry| {
                                    format!(
                                        "{} — {}",
                                        entry_state_label(entry.state),
                                        reason_label(&entry.reason)
                                    )
                                },
                            );
                            format!("{exclusion} · search-only; not eligible for output")
                        }
                    ));
                });
                if row.match_count > row.occurrences.len() {
                    row_ui.weak(format!(
                        "Showing {} of {} occurrence snippets; the displayed snippet count is bounded.",
                        row.occurrences.len(),
                        row.match_count
                    ));
                }
            },
        );
    });
}

fn render_occurrence_row(
    ui: &mut egui::Ui,
    file: &search::FileMatch,
    occurrence: &search::Occurrence,
    occurrence_index: usize,
    revision: search::Revision,
    actions: &mut Vec<UiAction>,
) {
    let width = ui.available_width();
    let row_id = egui::Id::new((
        "repository-search-occurrence",
        revision.project,
        revision.query,
        file.key.as_path(),
        occurrence_index,
    ));
    ui.push_id(row_id, |ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(width, SEARCH_ROW_HEIGHT),
            egui::Layout::top_down(egui::Align::Min),
            |row_ui| {
                row_ui.add_space(2.0);
                let location = occurrence.line.map_or_else(
                    || "Filename/path hit · no original source line".into(),
                    |line| format!("Original source line {line}"),
                );
                row_ui.horizontal(|ui| {
                    ui.weak(location);
                    if let Some(kind) = occurrence.declaration {
                        ui.label(format!("Rust {kind} declaration"));
                    } else if let Some(label) = file.symbol_label {
                        ui.weak(if label.contains("fallback") {
                            "Text fallback hit"
                        } else {
                            "Textual identifier hit (not resolved)"
                        });
                    }
                    if !file.admitted {
                        ui.weak("excluded · search-only");
                    }
                });
                let snippet = row_ui.add_sized(
                    [row_ui.available_width(), 28.0],
                    egui::Label::new(highlighted_snippet(row_ui, occurrence))
                        .truncate()
                        .sense(egui::Sense::click()),
                );
                if snippet.clicked() {
                    actions.push(UiAction::Preview {
                        key: file.key.clone(),
                        occurrence: Some(occurrence_index),
                        admitted: file.admitted,
                    });
                }
                snippet.on_hover_text(occurrence.snippet.as_str());
            },
        );
    });
}

fn highlighted_snippet(ui: &egui::Ui, occurrence: &search::Occurrence) -> egui::text::LayoutJob {
    let text = occurrence.snippet.as_str();
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = ui.available_width();
    let normal = egui::TextFormat {
        font_id: egui::FontId::monospace(12.0),
        color: ui.visuals().text_color(),
        ..Default::default()
    };
    let highlighted = egui::TextFormat {
        background: ui.visuals().selection.bg_fill,
        font_id: egui::FontId::monospace(12.0),
        color: ui.visuals().text_color(),
        ..Default::default()
    };
    let range = occurrence.highlight.clone();
    if range.start <= range.end
        && range.end <= text.len()
        && text.is_char_boundary(range.start)
        && text.is_char_boundary(range.end)
    {
        if range.start > 0 {
            job.append(&text[..range.start], 0.0, normal.clone());
        }
        job.append(&text[range.clone()], 0.0, highlighted);
        if range.end < text.len() {
            job.append(&text[range.end..], 0.0, normal);
        }
    } else {
        job.append(text, 0.0, normal);
    }
    job
}

fn skip_label(reason: search::Skip) -> &'static str {
    match reason {
        search::Skip::Pruned => "pruned directory; descendants were not searched",
        search::Skip::TooLarge => "file exceeded the per-file search bound",
        search::Skip::InvalidText => "not searchable UTF-8 text or contains binary data",
        search::Skip::RegexLine => "regex line exceeded the 8 KiB work bound",
        search::Skip::Unreadable => "unreadable catalog entry",
        search::Skip::GuardedRead => "guarded source read failed or source changed",
        search::Skip::SourceChanged => "source changed during search; refresh and rerun",
    }
}

fn truncate_text(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::{tests::write, Operation},
        preferences::Preferences,
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::{mpsc, Mutex},
    };

    const TIMEOUT: Duration = Duration::from_secs(10);
    const SCALE_SOURCE_FILES: usize = 10_000;
    const SCALE_MATCHING_FILES: usize = 512;
    const SCALE_PRUNED_FILES: usize = 1_000;
    type CatalogOperationLog = Arc<Mutex<Vec<(Operation, PathBuf)>>>;
    type CatalogHook = Box<dyn Fn(Operation, &Path) + Send + Sync>;

    struct Fixture {
        _temp: tempfile::TempDir,
        controller: Controller,
        search: SearchPanel,
        output: PathBuf,
        wake: mpsc::Receiver<()>,
        ctx: egui::Context,
    }

    impl Fixture {
        fn new(file_count: usize, large: bool) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("synthetic project");
            fs::create_dir_all(&root).unwrap();
            fs::create_dir_all(root.join("src")).unwrap();
            write(
                &root,
                "src/module.rs",
                "needle in a nested synthetic module\n",
            );
            for index in 0..file_count {
                fs::write(
                    root.join(format!("file-{index:04}.rs")),
                    format!("fn synthetic_{index}() {{ let _ = \"needle\"; }}\nneedle again\n"),
                )
                .unwrap();
            }
            write(&root, ".gitignore", "*.secret\n");
            write(&root, "excluded.secret", "needle in excluded content\n");
            if large {
                let mut content = String::from("needle in the large file\n");
                content.push_str(&"x".repeat(search::FILE_LIMIT + 32));
                write(&root, "large.txt", &content);
            }

            Self::from_project(temp, root, None).0
        }

        fn scale() -> (Self, Duration, CatalogOperationLog) {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("synthetic scale project");
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(
                root.join("Cargo.toml"),
                "[package]\nname = \"synthetic-scale\"\nversion = \"0.0.0\"\n",
            )
            .unwrap();

            for group in 0..20 {
                for segment in 0..10 {
                    let directory = root.join(format!("src/group-{group:02}/segment-{segment:02}"));
                    fs::create_dir_all(&directory).unwrap();
                    for local in 0..50 {
                        let index = group * 500 + segment * 50 + local;
                        let contents = if index < SCALE_MATCHING_FILES {
                            "repeat-token repeat-token needle\n"
                        } else {
                            "repeat-token repeat-token unrelated\n"
                        };
                        fs::write(directory.join(format!("file-{index:05}.rs")), contents).unwrap();
                    }
                }
            }

            for shard in 0..10 {
                let directory = root.join(format!("target/deps/shard-{shard:02}"));
                fs::create_dir_all(&directory).unwrap();
                for local in 0..(SCALE_PRUNED_FILES / 10) {
                    fs::write(
                        directory.join(format!("generated-{local:04}.rs")),
                        "repeat-token repeat-token needle\n",
                    )
                    .unwrap();
                }
            }

            let canonical_root = root.canonicalize().unwrap();
            let operations = Arc::new(Mutex::new(Vec::new()));
            let trace = Arc::clone(&operations);
            let hook = Box::new(move |operation, path: &Path| {
                let relative = path
                    .strip_prefix(&canonical_root)
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|_| path.to_owned());
                trace.lock().unwrap().push((operation, relative));
            });
            let (fixture, catalog_elapsed) = Self::from_project(temp, root, Some(hook));
            (fixture, catalog_elapsed, operations)
        }

        fn from_project(
            temp: tempfile::TempDir,
            root: PathBuf,
            catalog_hook: Option<CatalogHook>,
        ) -> (Self, Duration) {
            let output = temp.path().join("synthetic-output.txt");
            let (send, wake) = mpsc::channel();
            let controller_wake = send.clone();
            let mut controller = Controller::new(
                temp.path().to_owned(),
                Preferences::default(),
                Arc::new(move || {
                    let _ = controller_wake.send(());
                }),
            )
            .unwrap();
            if let Some(hook) = catalog_hook {
                controller.instrument_catalog_for_test(hook).unwrap();
            }
            let catalog_started = Instant::now();
            controller.load(root.clone(), &output);
            while controller.is_scanning() {
                controller.poll(&output);
                if controller.is_scanning() {
                    wake.recv_timeout(TIMEOUT)
                        .expect("synthetic catalog did not finish");
                }
            }
            assert!(
                controller.discovery_complete(),
                "{}",
                controller.scan_status
            );
            let catalog_elapsed = catalog_started.elapsed();
            controller.set_group(Some(Vec::new()));

            let ctx = egui::Context::default();
            let search_ctx = ctx.clone();
            let search_wake = send.clone();
            let mut search = SearchPanel::new(Arc::new(move || {
                search_ctx.request_repaint();
                let _ = search_wake.send(());
            }));
            search.poll(&controller, &ctx);
            (
                Self {
                    _temp: temp,
                    controller,
                    search,
                    output,
                    wake,
                    ctx,
                },
                catalog_elapsed,
            )
        }

        fn run_query(&mut self, text: &str, mode: Mode) {
            self.search.query_text = text.into();
            self.search.mode = mode;
            self.search.invalidate_query(Some(&self.controller));
            assert!(
                self.search.query_error.is_none(),
                "{:?}",
                self.search.query_error
            );
            self.search.submit_at = None;
            self.search.submit(&self.controller);
            self.wait_for_search();
        }

        fn wait_for_search(&mut self) {
            for _ in 0..100 {
                self.search.poll(&self.controller, &self.ctx);
                if self.search.job.as_ref().is_some_and(|job| !job.running()) {
                    return;
                }
                self.wake
                    .recv_timeout(TIMEOUT)
                    .expect("synthetic search worker did not wake");
            }
            panic!("synthetic search did not settle");
        }

        fn frame(&mut self, size: egui::Vec2) {
            let _ = self.ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    focused: true,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        self.search.show_bar(ui, &self.controller, ctx);
                        ui.separator();
                        self.search.results_ui(ui, &mut self.controller);
                    });
                },
            );
        }
    }

    fn into_context_app(
        fixture: Fixture,
    ) -> (
        super::super::ContextApp,
        tempfile::TempDir,
        mpsc::Receiver<()>,
        egui::Context,
        PathBuf,
    ) {
        let Fixture {
            _temp,
            controller,
            search,
            output,
            wake,
            ctx,
        } = fixture;
        let root = controller.root.as_ref().unwrap().path.clone();
        let destination = output.display().to_string();
        let app = super::super::ContextApp {
            model: controller,
            tree: crate::tree::FileTree::default(),
            tree_widgets: Vec::new(),
            settings_path: None,
            settings_error: None,
            path: root.display().to_string(),
            submitted_text: None,
            destination,
            legacy_templates: crate::instruction_templates::LegacyTemplateSet::default(),
            rich_templates: crate::instruction_templates::RichTemplateStore::default(),
            selected_templates: Vec::new(),
            template_variables: crate::instruction_templates::TemplateVariables::default(),
            composed_instructions: crate::instruction_templates::ComposedInstructions::default(),
            final_instructions: crate::instruction_templates::FinalInstructionState::default(),
            add_template_choice: None,
            template_search: String::new(),
            template_preview: None,
            template_action_status: None,
            groups: Vec::new(),
            next_group_id: 1,
            group: None,
            manage_templates: false,
            manage_groups: false,
            compact_tab: super::super::CompactTab::Files,
            center_tab: super::super::CenterTab::Preview,
            preview: crate::preview_job::PreviewState::default(),
            package_page: 0,
            duplicate_group: 0,
            skip_diagnostics_page: 0,
            group_can_save: true,
            group_save_status: None,
            legacy_presets_can_edit: true,
            legacy_presets_can_save: true,
            legacy_presets_save_status: None,
            rich_templates_can_save: true,
            rich_templates_save_status: None,
            search,
            context_feedback: None,
            context_action_revision: 0,
            editor_executable: None,
            editor_status: None,
            context_launch: None,
        };
        (app, _temp, wake, ctx, output)
    }

    fn files_frame(
        app: &mut super::super::ContextApp,
        ctx: &egui::Context,
        size: egui::Vec2,
    ) -> Duration {
        let started = Instant::now();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                focused: true,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.files(ui));
            },
        );
        started.elapsed()
    }

    fn search_frame(
        app: &mut super::super::ContextApp,
        ctx: &egui::Context,
        size: egui::Vec2,
    ) -> Duration {
        let started = Instant::now();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                focused: true,
                ..Default::default()
            },
            |ctx| {
                let search = &mut app.search;
                let model = &mut app.model;
                egui::CentralPanel::default().show(ctx, |ui| {
                    search.show_bar(ui, model, ctx);
                    ui.separator();
                    search.results_ui(ui, model);
                });
            },
        );
        started.elapsed()
    }

    #[test]
    fn two_queries_merge_excerpts_and_stale_export_preserves_previous_until_rebuilt() {
        use crate::{
            context::{Coverage, Detail},
            file_ops::FOOTER,
        };
        let mut f = Fixture::new(0, false);
        let source = f._temp.path().join("synthetic project/src/module.rs");
        let refresh = |f: &mut Fixture| {
            f.controller.refresh(&f.output);
            while f.controller.is_scanning() {
                f.controller.poll(&f.output);
                if f.controller.is_scanning() {
                    f.wake.recv_timeout(TIMEOUT).unwrap();
                }
            }
            f.search.poll(&f.controller, &f.ctx);
        };
        let generate = |f: &mut Fixture| {
            f.controller
                .generate(f.output.clone(), String::new(), false);
            while f.controller.export.is_some() {
                f.controller.poll(&f.output);
                if f.controller.export.is_some() {
                    f.wake.recv_timeout(TIMEOUT).unwrap();
                }
            }
            fs::read_to_string(&f.output).unwrap()
        };
        let apply = |f: &mut Fixture, rebuild| {
            f.search.job.as_ref().unwrap().apply_coverage(
                &mut f.controller,
                Action::Add,
                Target::AllAdmitted,
                Some(0),
                rebuild,
            )
        };
        let original = "é header\r\nalpha\r\nbeta\r\nhidden\r\nlast";
        // This fixture pins the excerpt-only wire bytes. Summary modes have
        // separate exact render/publication fixtures.
        f.controller.summary_mode = crate::project_summary::Mode::Disabled;
        fs::write(&source, original).unwrap();
        refresh(&mut f);
        f.run_query("alpha", Mode::Content);
        let key = RelativeKey::new(std::path::Path::new("src/module.rs")).unwrap();
        f.controller.set_global_detail(Detail::Outline).unwrap();
        let draft = f.controller.draft;
        assert!(apply(&mut f, false)
            .unwrap_err()
            .contains("require whole files"));
        assert!(f.controller.excerpt(&key).is_none());
        assert!(!f.controller.selected(&key));
        assert_eq!(f.controller.draft, draft);
        f.controller.set_global_detail(Detail::Full).unwrap();
        assert_eq!(apply(&mut f, false), Ok(1));
        f.run_query("beta", Mode::Content);
        assert_eq!(apply(&mut f, false), Ok(1));
        let tag = key.as_path().to_str().unwrap();
        let expected = format!(
            concat!(
                "<{0}>\n",
                "[{0}: omitted lines 1-1]\n",
                "[{0}: original lines 2-3]\n",
                "alpha\r\nbeta\r\n",
                "[{0}: omitted lines 4-5]\n",
                "\n</{0}>\n\n{1}"
            ),
            tag, FOOTER
        );
        assert_eq!(generate(&mut f), expected);

        // Same length, different original bytes; refresh retains the old origin.
        let original_coverage = f.controller.excerpt(&key).cloned().unwrap();
        let changed = original.replace("hidden", "edited");
        fs::write(&source, &changed).unwrap();
        refresh(&mut f);
        assert_eq!(f.controller.excerpt(&key), Some(&original_coverage));
        assert_eq!(generate(&mut f), expected);
        assert!(f.controller.export_status.contains("stored fingerprint"));
        f.run_query("beta", Mode::Content);
        assert!(apply(&mut f, false).unwrap_err().contains("stale"));
        assert_eq!(apply(&mut f, true), Ok(1));
        assert!(generate(&mut f).contains(&format!("[{tag}: original lines 3-3]\nbeta\r\n")));
        // A successful export invalidates old search actions (artifact exclusion).
        assert_eq!(
            apply(&mut f, false),
            Err("Search results are not ready or are stale.")
        );
        f.controller.choose(key.clone(), true);
        f.search.poll(&f.controller, &f.ctx);
        f.run_query("beta", Mode::Content);
        assert_eq!(apply(&mut f, false), Ok(1));
        assert!(!matches!(
            f.controller.excerpt(&key),
            Some(Coverage::Excerpts { .. })
        ));
        assert_eq!(
            generate(&mut f),
            format!("<{tag}>\n{changed}\n</{tag}>\n\n{FOOTER}")
        );
    }

    fn key(path: &str) -> RelativeKey {
        RelativeKey::new(Path::new(path)).unwrap()
    }

    #[test]
    fn edits_debounce_and_invalidate_old_actions_without_selecting_files() {
        let mut fixture = Fixture::new(3, false);
        let original = fixture.controller.selected_keys().clone();
        let before = Instant::now();
        fixture.search.query_text = "needle phrase".into();
        fixture.search.invalidate_query(Some(&fixture.controller));
        assert!(fixture
            .search
            .submit_at
            .is_some_and(|deadline| { deadline.duration_since(before) >= DEBOUNCE }));
        assert_eq!(fixture.controller.selected_keys(), &original);

        fixture.search.submit_at = None;
        fixture.search.submit(&fixture.controller);
        fixture.wait_for_search();
        let result = fixture
            .search
            .job
            .as_ref()
            .and_then(|job| job.results(&fixture.controller))
            .expect("search result");
        assert!(result.complete());
        assert_eq!(fixture.controller.selected_keys(), &original);

        fixture.search.query_text = "changed query".into();
        fixture.search.invalidate_query(Some(&fixture.controller));
        assert!(fixture
            .search
            .job
            .as_ref()
            .is_some_and(|job| job.results(&fixture.controller).is_none()));
        assert_eq!(fixture.controller.selected_keys(), &original);
    }

    #[test]
    fn core_modes_scopes_and_type_filters_are_explicit_in_the_query() {
        let fixture = Fixture::new(2, false);
        let mut panel = fixture.search;
        panel.query_text = "two words stay together".into();
        for mode in [
            Mode::Content,
            Mode::Phrase,
            Mode::Filename,
            Mode::Path,
            Mode::Regex,
            Mode::AllTerms,
            Mode::AnyTerm,
        ] {
            panel.mode = mode;
            let query = panel.query(&fixture.controller, false).unwrap();
            assert_eq!(query.mode, mode);
            assert_eq!(query.text, "two words stay together");
            assert_eq!(query.scope, Scope::Project);
        }

        panel.extension_text = "rs, <none>".into();
        panel.languages.insert(LanguageKind::Rust);
        for scope in [
            (ScopeKind::Project, Scope::Project),
            (ScopeKind::Selected, Scope::Selected),
            (ScopeKind::Unselected, Scope::Unselected),
        ] {
            panel.scope_kind = scope.0;
            assert_eq!(
                panel.query(&fixture.controller, false).unwrap().scope,
                scope.1
            );
        }
        panel.scope_kind = ScopeKind::Subtree;
        panel.scope_key = Some(key("src"));
        assert_eq!(
            panel.query(&fixture.controller, false).unwrap().scope,
            Scope::Subtree(key("src"))
        );
        panel.scope_kind = ScopeKind::FileTypes;
        let query = panel.query(&fixture.controller, false).unwrap();
        assert_eq!(query.scope, Scope::FileTypes(query.types.clone()));
        assert_eq!(
            query.types.extensions,
            [OsString::from("rs"), OsString::new()]
        );
        assert_eq!(query.types.languages, [LanguageKind::Rust]);

        panel.extension_text.clear();
        panel.languages.clear();
        assert!(panel.query(&fixture.controller, false).is_err());
    }

    #[test]
    fn invalid_regex_is_inline_and_known_excluded_hits_cannot_be_selected() {
        let mut fixture = Fixture::new(2, false);
        let before = fixture.controller.selected_keys().clone();
        fixture.search.query_text = "[".into();
        fixture.search.mode = Mode::Regex;
        fixture.search.invalidate_query(Some(&fixture.controller));
        assert!(fixture.search.query_error.is_some());
        assert!(fixture.search.submit_at.is_none());
        assert_eq!(fixture.controller.selected_keys(), &before);

        fixture.search.mode = Mode::Content;
        fixture.search.query_text = "needle".into();
        fixture.search.include_excluded = true;
        fixture.search.invalidate_query(Some(&fixture.controller));
        fixture.search.submit_at = None;
        fixture.search.submit(&fixture.controller);
        fixture.wait_for_search();
        let key = key("excluded.secret");
        let result = fixture
            .search
            .job
            .as_ref()
            .and_then(|job| job.results(&fixture.controller))
            .expect("scoped excluded result");
        let excluded = result.rows.iter().find(|row| row.key == key).unwrap();
        assert!(!excluded.admitted);
        assert_eq!(fixture.controller.selected_keys(), &before);
        assert!(fixture
            .search
            .job
            .as_ref()
            .unwrap()
            .apply(
                &mut fixture.controller,
                Action::Add,
                Target::Chosen(&BTreeSet::from([key]))
            )
            .is_err());
        assert_eq!(fixture.controller.selected_keys(), &before);
    }

    #[test]
    fn filename_and_path_hits_have_no_original_line_to_jump_to() {
        let mut fixture = Fixture::new(2, false);
        fixture.run_query("file-0000.rs", Mode::Filename);
        let filename_key = key("file-0000.rs");
        assert_eq!(
            fixture.search.job.as_ref().unwrap().preview_target(
                &fixture.controller,
                &filename_key,
                Some(0)
            ),
            Some((filename_key, None))
        );
        fixture.run_query("file-0001.rs", Mode::Path);
        let key = key("file-0001.rs");
        assert_eq!(
            fixture
                .search
                .job
                .as_ref()
                .unwrap()
                .preview_target(&fixture.controller, &key, Some(0)),
            Some((key, None))
        );
    }

    #[test]
    fn diagnostic_retry_is_a_separate_single_file_search() {
        let mut fixture = Fixture::new(1, true);
        fixture.run_query("needle", Mode::Content);
        let key = key("large.txt");
        let result = fixture
            .search
            .job
            .as_ref()
            .and_then(|job| job.results(&fixture.controller))
            .expect("initial partial result");
        assert!(result.diagnostics.iter().any(|diagnostic| {
            diagnostic.key == key && diagnostic.reason == search::Skip::TooLarge
        }));
        assert!(!result.complete());

        let mut preview = None;
        fixture.search.apply_ui_actions(
            &mut fixture.controller,
            vec![UiAction::Retry(key.clone())],
            &mut preview,
        );
        fixture.wait_for_search();
        let retry = fixture
            .search
            .job
            .as_ref()
            .and_then(|job| job.results(&fixture.controller))
            .expect("single-file retry result");
        assert!(retry.single_file_retry);
        assert_eq!(retry.rows.len(), 1);
        assert_eq!(retry.rows[0].key, key);
        assert!(fixture
            .search
            .job
            .as_ref()
            .unwrap()
            .apply(
                &mut fixture.controller,
                Action::Replace,
                Target::AllAdmitted
            )
            .is_err());
    }

    #[test]
    fn headless_wide_and_compact_frames_virtualize_and_reuse_the_cached_projection() {
        let mut fixture = Fixture::new(96, false);
        fixture.run_query("needle", Mode::Content);
        fixture.frame(egui::vec2(1440.0, 820.0));
        let rows = fixture.search.projection.rows.len();
        assert!(rows >= 96);
        let rendered =
            fixture.search.projection.rendered.end - fixture.search.projection.rendered.start;
        assert!(rendered < rows);
        let rebuilds = fixture.search.projection.rebuilds;

        fixture.frame(egui::vec2(720.0, 480.0));
        assert_eq!(fixture.search.projection.rebuilds, rebuilds);
        assert_eq!(fixture.controller.selection_count(), 0);

        fixture.search.result_filter = "file-".into();
        fixture.search.projection.invalidate();
        fixture.frame(egui::vec2(720.0, 480.0));
        let key = key("file-0095.rs");
        let result = fixture
            .search
            .job
            .as_ref()
            .unwrap()
            .results(&fixture.controller)
            .unwrap();
        assert!(result.rows.iter().any(|row| row.key == key));
        assert_eq!(fixture.search.projection.matching_files, 96);
        assert_eq!(fixture.search.projection.excluded_files, 0);
        assert!(fixture.search.projection.eligible_keys.contains(&key));
        let file_row = fixture
            .search
            .projection
            .rows
            .iter()
            .position(|row| {
                matches!(
                    row,
                    ResultRow::File(index) if result.rows[*index].key == key
                )
            })
            .unwrap();
        assert!(
            !(fixture.search.projection.rendered.start..fixture.search.projection.rendered.end)
                .contains(&file_row),
            "the selected test result must be outside the rendered viewport"
        );
        let mut preview = None;
        fixture.search.apply_ui_actions(
            &mut fixture.controller,
            vec![UiAction::Apply {
                action: Action::Add,
                keys: fixture.search.projection.eligible_keys.clone(),
                all_admitted: false,
            }],
            &mut preview,
        );
        assert!(fixture.controller.selected(&key));
    }

    #[test]
    fn subtree_search_scope_and_excluded_confirmation_reset_together() {
        let fixture = Fixture::new(1, false);
        let mut panel = fixture.search;
        panel.include_excluded = true;
        panel.scope_kind = ScopeKind::Subtree;
        panel.scope_key = Some(key("src"));
        panel.set_subtree_scope(key("src"), &fixture.controller);
        assert_eq!(panel.scope_kind, ScopeKind::Subtree);
        assert_eq!(panel.scope_key, Some(key("src")));
        assert!(!panel.include_excluded);
        assert_eq!(
            panel.query(&fixture.controller, false).unwrap().scope,
            Scope::Subtree(key("src"))
        );
    }

    #[test]
    fn refresh_and_root_switch_invalidate_results_and_reset_scoped_confirmation() {
        let mut fixture = Fixture::new(2, false);
        fixture.run_query("needle", Mode::Content);
        let old_revision = fixture
            .search
            .job
            .as_ref()
            .unwrap()
            .results(&fixture.controller)
            .unwrap()
            .revision;
        fixture.search.scope_kind = ScopeKind::Subtree;
        fixture.search.scope_key = Some(key("src"));
        fixture.search.scope_text = "src".into();
        fixture.search.include_excluded = true;

        fixture.controller.refresh(&fixture.output);
        while fixture.controller.is_scanning() {
            fixture.controller.poll(&fixture.output);
            fixture.search.poll(&fixture.controller, &fixture.ctx);
            if fixture.controller.is_scanning() {
                fixture
                    .wake
                    .recv_timeout(TIMEOUT)
                    .expect("refresh scan did not wake");
            }
        }
        fixture.search.poll(&fixture.controller, &fixture.ctx);
        assert_eq!(fixture.search.scope_kind, ScopeKind::Subtree);
        assert!(!fixture.search.include_excluded);
        assert!(fixture
            .search
            .job
            .as_ref()
            .and_then(|job| job.results(&fixture.controller))
            .is_none_or(|result| {
                result.revision.query != old_revision.query
                    || result.revision.catalog != old_revision.catalog
            }));

        let next_root = fixture._temp.path().join("next project");
        fs::create_dir_all(&next_root).unwrap();
        write(&next_root, "next.rs", "needle in the next project\n");
        fixture.controller.load(next_root, &fixture.output);
        while fixture.controller.is_scanning() {
            fixture.controller.poll(&fixture.output);
            fixture.search.poll(&fixture.controller, &fixture.ctx);
            if fixture.controller.is_scanning() {
                fixture
                    .wake
                    .recv_timeout(TIMEOUT)
                    .expect("new project scan did not wake");
            }
        }
        fixture.search.poll(&fixture.controller, &fixture.ctx);
        assert_eq!(fixture.search.scope_kind, ScopeKind::Project);
        assert!(fixture.search.scope_key.is_none());
        assert!(!fixture.search.include_excluded);
        assert!(fixture
            .search
            .job
            .as_ref()
            .and_then(|job| job.results(&fixture.controller))
            .is_none_or(|result| result.revision.project != old_revision.project));
    }

    #[test]
    fn removed_subtree_stays_invalid_instead_of_searching_the_project() {
        let mut fixture = Fixture::new(2, false);
        fixture
            .search
            .set_subtree_scope(key("src"), &fixture.controller);
        fixture.run_query("needle", Mode::Content);
        let root = fixture.controller.root.as_ref().unwrap().path.clone();
        fs::remove_dir_all(root.join("src")).unwrap();
        fixture.controller.refresh(&fixture.output);
        while fixture.controller.is_scanning() {
            fixture.controller.poll(&fixture.output);
            fixture.search.poll(&fixture.controller, &fixture.ctx);
            if fixture.controller.is_scanning() {
                fixture.wake.recv_timeout(TIMEOUT).unwrap();
            }
        }
        fixture.search.poll(&fixture.controller, &fixture.ctx);
        assert_eq!(fixture.search.scope_kind, ScopeKind::Subtree);
        assert_eq!(fixture.search.scope_text, "src");
        assert!(fixture.search.scope_key.is_none());
        assert!(fixture.search.submit_at.is_none());
        assert!(fixture.search.query_error.is_some());
        assert!(fixture
            .search
            .job
            .as_ref()
            .unwrap()
            .results(&fixture.controller)
            .is_none());
        fixture.search.submit(&fixture.controller);
        assert!(!fixture.search.job.as_ref().unwrap().running());
        fixture.search.scope_kind = ScopeKind::Project;
        fixture.run_query("needle", Mode::Content);
        assert_eq!(
            fixture
                .search
                .job
                .as_ref()
                .unwrap()
                .results(&fixture.controller)
                .unwrap()
                .rows
                .len(),
            2
        );
    }

    #[test]
    fn exact_path_retry_works_when_diagnostic_sample_is_full() {
        let mut fixture = Fixture::new(1, true);
        let root = fixture.controller.root.as_ref().unwrap().path.clone();
        for index in 0..40 {
            write(&root, &format!("bad-{index:02}.txt"), "\0");
        }
        fixture.controller.refresh(&fixture.output);
        while fixture.controller.is_scanning() {
            fixture.controller.poll(&fixture.output);
            fixture.search.poll(&fixture.controller, &fixture.ctx);
            if fixture.controller.is_scanning() {
                fixture.wake.recv_timeout(TIMEOUT).unwrap();
            }
        }
        fixture.run_query("needle", Mode::Content);
        let job = fixture.search.job.as_mut().unwrap();
        let result = job.results(&fixture.controller).unwrap();
        assert!(result.progress.skipped > result.diagnostics.len());
        let large = parse_retry_key("large.txt").unwrap();
        assert!(!result.diagnostics.iter().any(|item| item.key == large));
        assert!(parse_retry_key("../large.txt").is_none());
        assert_eq!(parse_retry_key(" large.txt"), Some(key(" large.txt")));
        assert!(job
            .retry_file(&fixture.controller, &key("file-0000.rs"))
            .is_err());
        fixture.search.apply_ui_actions(
            &mut fixture.controller,
            vec![UiAction::Retry(large.clone())],
            &mut None,
        );
        fixture.wait_for_search();
        let result = fixture
            .search
            .job
            .as_ref()
            .unwrap()
            .results(&fixture.controller)
            .unwrap();
        assert!(result.single_file_retry);
        assert_eq!(result.rows[0].key, large);
        fixture
            .search
            .set_subtree_scope(key("src"), &fixture.controller);
        fixture.run_query("needle", Mode::Content);
        assert!(fixture
            .search
            .job
            .as_mut()
            .unwrap()
            .retry_file(&fixture.controller, &large)
            .is_err());
    }

    #[test]
    fn m7_scale_fixture_measures_catalog_search_and_virtualized_views() {
        let (fixture, catalog_elapsed, operations) = Fixture::scale();
        let root = fixture
            .controller
            .root
            .as_ref()
            .expect("scale project was loaded")
            .path
            .clone();
        let eligible = SCALE_SOURCE_FILES + 1; // the 10,000 Rust files and Cargo.toml
        let eligible_files = fixture
            .controller
            .rows
            .iter()
            .filter(|entry| entry.kind == EntryKind::File && entry.state == EntryState::Admitted)
            .count();
        assert_eq!(eligible_files, eligible);
        assert_eq!(fixture.controller.counts.admitted_files, eligible);
        assert_eq!(fixture.controller.counts.pruned_directories, 1);
        let pruned = key("target");
        assert_eq!(
            fixture
                .controller
                .rows
                .iter()
                .find(|entry| entry.key == pruned)
                .map(|entry| entry.state),
            Some(EntryState::Pruned),
        );
        assert_eq!(
            fixture
                .controller
                .rows
                .iter()
                .filter(|entry| entry.key.as_path().starts_with(Path::new("target")))
                .count(),
            1,
            "only the pruned root is cataloged; its 1,000 descendants are not"
        );

        let trace = operations.lock().unwrap();
        let pruned_operations = trace
            .iter()
            .filter(|(_, path)| path.starts_with(Path::new("target")))
            .count();
        let enumerate_operations = trace
            .iter()
            .filter(|(operation, _)| *operation == Operation::Enumerate)
            .count();
        let read_operations = trace
            .iter()
            .filter(|(operation, _)| *operation == Operation::Read)
            .count();
        assert_eq!(pruned_operations, 0);
        assert!(enumerate_operations > 20);
        drop(trace);

        // The source fixture contains two exact-content groups: 512 matching
        // files and 9,488 non-matching files. Search terms are repeated both
        // in the query and within each file.
        let matching_bytes = fs::read(root.join("src/group-00/segment-00/file-00000.rs")).unwrap();
        assert_eq!(
            matching_bytes,
            fs::read(root.join("src/group-01/segment-00/file-00500.rs")).unwrap()
        );
        let other_bytes = fs::read(root.join("src/group-01/segment-00/file-00512.rs")).unwrap();
        assert_eq!(
            other_bytes,
            fs::read(root.join("src/group-19/segment-09/file-09999.rs")).unwrap()
        );
        assert_ne!(matching_bytes, other_bytes);

        let (mut app, _temp, wake, ctx, _output) = into_context_app(fixture);
        app.sync_tree();
        let directories: Vec<_> = app
            .model
            .rows
            .iter()
            .filter(|entry| {
                entry.kind == EntryKind::Directory && entry.state == EntryState::Admitted
            })
            .map(|entry| entry.key.clone())
            .collect();
        for directory in directories {
            app.tree.toggle_expanded(&directory);
        }
        app.tree.prepare_projection();

        let offscreen_folder = key("src/group-19/segment-09");
        let folder_index = app
            .tree
            .projected_index(&offscreen_folder)
            .expect("deep folder is in the expanded tree projection");
        assert!(folder_index > SCALE_SOURCE_FILES * 9 / 10);
        let tree_frame = files_frame(&mut app, &ctx, egui::vec2(1440.0, 820.0));
        let tree_stats = app.tree.render_stats();
        assert!(tree_stats.projected_rows >= SCALE_SOURCE_FILES);
        assert_eq!(
            tree_stats.rendered_rows,
            tree_stats.rendered_end - tree_stats.rendered_start
        );
        assert!(tree_stats.rendered_rows < 64);
        assert!(
            !(tree_stats.rendered_start..tree_stats.rendered_end).contains(&folder_index),
            "the selected folder is outside the rendered viewport"
        );
        let tree_rebuilds = tree_stats.projection_rebuilds;

        let folder_files: BTreeSet<_> = app
            .model
            .rows
            .iter()
            .filter(|entry| {
                entry.kind == EntryKind::File
                    && entry.state == EntryState::Admitted
                    && entry.key.as_path().starts_with(offscreen_folder.as_path())
            })
            .map(|entry| entry.key.clone())
            .collect();
        assert_eq!(folder_files.len(), 50);
        app.model.choose_folder(offscreen_folder.clone(), true);
        app.sync_tree();
        assert_eq!(
            app.tree.counts_for(&offscreen_folder).selected_files,
            folder_files.len()
        );
        assert_eq!(app.model.selected_keys(), &folder_files);
        let idle_tree_frame = files_frame(&mut app, &ctx, egui::vec2(720.0, 480.0));
        assert_eq!(app.tree.render_stats().projection_rebuilds, tree_rebuilds);

        app.search.query_text = "repeat-token repeat-token needle".into();
        app.search.mode = Mode::AllTerms;
        app.search.invalidate_query(Some(&app.model));
        assert!(app.search.query_error.is_none());
        app.search.submit_at = None;
        let search_started = Instant::now();
        app.search.submit(&app.model);
        while app.search.job.as_ref().is_some_and(SearchJob::running) {
            app.search.poll(&app.model, &ctx);
            if app.search.job.as_ref().is_some_and(SearchJob::running) {
                wake.recv_timeout(TIMEOUT)
                    .expect("scale search worker did not wake");
            }
        }
        app.search.poll(&app.model, &ctx);
        let search_elapsed = search_started.elapsed();

        let result = app
            .search
            .job
            .as_ref()
            .and_then(|job| job.results(&app.model))
            .expect("complete scale search result");
        assert!(result.complete(), "{result:?}");
        assert_eq!(result.progress.candidates, eligible);
        assert_eq!(result.progress.examined, eligible);
        assert_eq!(result.progress.matching_files, SCALE_MATCHING_FILES);
        assert_eq!(result.rows.len(), SCALE_MATCHING_FILES);
        assert!(result
            .rows
            .iter()
            .all(|row| row.match_count == 3 && row.matched_terms == 2));
        let last_match = result.rows.last().unwrap().key.clone();

        let search_frame_time = search_frame(&mut app, &ctx, egui::vec2(1440.0, 900.0));
        let result_rows = app.search.projection.rows.len();
        let result_range = app.search.projection.rendered.clone();
        let result_rebuilds = app.search.projection.rebuilds;
        assert_eq!(result_rows, SCALE_MATCHING_FILES);
        assert!(result_range.len() < 64);
        let last_match_row = app
            .search
            .projection
            .rows
            .iter()
            .position(|row| {
                matches!(
                    row,
                    ResultRow::File(index)
                        if app.search.job.as_ref().unwrap().results(&app.model).unwrap().rows[*index].key
                            == last_match
                )
            })
            .expect("last result is projected");
        assert!(!result_range.contains(&last_match_row));

        let all_result_keys = app.search.projection.eligible_keys.clone();
        assert_eq!(all_result_keys.len(), SCALE_MATCHING_FILES);
        let mut preview = None;
        app.search.apply_ui_actions(
            &mut app.model,
            vec![UiAction::Apply {
                action: Action::Add,
                keys: all_result_keys,
                all_admitted: false,
            }],
            &mut preview,
        );
        assert!(app.model.selected(&last_match));
        assert_eq!(
            app.model.selection_count(),
            folder_files.len() + SCALE_MATCHING_FILES
        );
        app.sync_tree();
        assert_eq!(
            app.tree.counts_for(&key("src")).selected_files,
            folder_files.len() + SCALE_MATCHING_FILES
        );

        for size in [egui::vec2(720.0, 480.0), egui::vec2(720.0, 480.0)] {
            let _ = files_frame(&mut app, &ctx, size);
            let _ = search_frame(&mut app, &ctx, size);
        }
        let final_tree_stats = app.tree.render_stats();
        assert_eq!(final_tree_stats.projection_rebuilds, tree_rebuilds);
        assert_eq!(app.search.projection.rebuilds, result_rebuilds);

        println!(
            concat!(
                "M7-A scale (headless egui, not a native UI run): ",
                "{} admitted files (10,000 Rust + Cargo.toml), ",
                "{} files under pruned target; catalog={:.2} ms, ",
                "search={:.2} ms; catalog operations={}/{} enumerate/read, ",
                "pruned operations={}; tree projection={} rows, ",
                "rendered={} rows, cached idle rebuilds={}, frame={:.2} ms; ",
                "search projection={} rows, rendered={} rows, cached idle rebuilds={}, ",
                "frame={:.2} ms; offscreen folder selected={}, offscreen search bulk selected={}"
            ),
            eligible,
            SCALE_PRUNED_FILES,
            catalog_elapsed.as_secs_f64() * 1000.0,
            search_elapsed.as_secs_f64() * 1000.0,
            enumerate_operations,
            read_operations,
            pruned_operations,
            final_tree_stats.projected_rows,
            final_tree_stats.rendered_rows,
            final_tree_stats.projection_rebuilds - tree_rebuilds,
            tree_frame.as_secs_f64() * 1000.0,
            result_rows,
            app.search.projection.rendered.len(),
            app.search.projection.rebuilds - result_rebuilds,
            search_frame_time.as_secs_f64() * 1000.0,
            folder_files.len(),
            SCALE_MATCHING_FILES
        );
        let _ = idle_tree_frame;
    }
}
