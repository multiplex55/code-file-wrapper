//! Owned egui application; project actions and export actions are independent.
use crate::{
    app_controller::{
        parse_path, Controller, ResultActionState, ResultActionStatus, SelectionSource,
    },
    app_job::{ExportStage, Job, ResultAction},
    catalog::{Entry, EntryKind, EntryState, ResolvedRoot},
    catalog_policy::Reason,
    context::{Cancellation, Detail, Progress, RelativeKey, SecondaryStatus},
    detection::DetectionReport,
    filetypes::{load_filetypes_for_gui, save_filetypes, FileTypeGroup},
    instruction_templates::{
        add_selection, compose_templates, expand_template, load_rich_templates, move_selection,
        remove_selection, save_rich_templates, template_matches_search, ComposedInstructions,
        FinalInstructionState, LegacyTemplateSet, RichTemplateStore, TemplateDefinition,
        TemplateId, TemplateKind, TemplateSelection, TemplateVariables,
    },
    preferences::{same_path, Preferences},
    presets::{load_presets_for_gui, save_presets},
    preview_job::{HighlightKind, PreviewLoadStatus, PreviewState},
    publication::{inspect, DirectoryChain},
    tree::{FileTree, SelectionCounts, TriState, VisibleRow, ROW_HEIGHT},
};
use eframe::egui;
#[path = "gui_search.rs"]
mod gui_search;
use gui_search::{SearchPanel, SearchPreview};
use rfd::FileDialog;
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) struct ContextApp {
    model: Controller,
    tree: FileTree,
    tree_widgets: Vec<TreeWidgetFocus>,
    settings_path: Option<PathBuf>,
    settings_error: Option<String>,
    path: String,
    submitted_text: Option<String>,
    destination: String,
    legacy_templates: LegacyTemplateSet,
    rich_templates: RichTemplateStore,
    selected_templates: Vec<TemplateSelection>,
    template_variables: TemplateVariables,
    composed_instructions: ComposedInstructions,
    final_instructions: FinalInstructionState,
    add_template_choice: Option<TemplateId>,
    template_search: String,
    template_preview: Option<TemplateId>,
    template_action_status: Option<String>,
    groups: Vec<GroupEditor>,
    next_group_id: u64,
    group: Option<GroupId>,
    manage_templates: bool,
    manage_groups: bool,
    compact_tab: CompactTab,
    center_tab: CenterTab,
    preview: PreviewState,
    package_page: usize,
    duplicate_group: usize,
    skip_diagnostics_page: usize,
    group_can_save: bool,
    group_save_status: Option<String>,
    legacy_presets_can_edit: bool,
    legacy_presets_can_save: bool,
    legacy_presets_save_status: Option<String>,
    rich_templates_can_save: bool,
    rich_templates_save_status: Option<String>,
    search: SearchPanel,
    context_feedback: Option<String>,
    context_action_revision: u64,
    editor_executable: Option<PathBuf>,
    editor_status: Option<String>,
    context_launch: Option<ContextLaunchJob>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CompactTab {
    #[default]
    Files,
    Search,
    Preview,
    Package,
    Duplicates,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CenterTab {
    Search,
    #[default]
    Preview,
    Package,
    Duplicates,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct GroupId(u64);

struct GroupEditor {
    id: GroupId,
    group: FileTypeGroup,
    extension_text: String,
}

#[derive(Clone)]
struct TreeWidgetFocus {
    id: egui::Id,
    key: RelativeKey,
    project_epoch: u64,
    #[cfg(test)]
    rect: egui::Rect,
}

struct ContextLaunchJob {
    project_epoch: u64,
    action_revision: u64,
    description: String,
    work: Job<io::Result<()>>,
}

impl GroupEditor {
    fn new(id: GroupId, group: FileTypeGroup) -> Self {
        Self {
            id,
            extension_text: group.extensions.join(", "),
            group,
        }
    }

    fn empty(id: GroupId) -> Self {
        Self::new(
            id,
            FileTypeGroup {
                name: "New group".into(),
                extensions: vec![],
            },
        )
    }

    fn apply_extension_text(&mut self) {
        self.group.extensions = self
            .extension_text
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
    }
}

impl ContextApp {
    pub fn new(
        ctx: &egui::Context,
        cwd: PathBuf,
        settings_path: Option<PathBuf>,
        prefs: Preferences,
        settings_error: Option<String>,
    ) -> io::Result<Self> {
        let model_ctx = ctx.clone();
        let search_ctx = ctx.clone();
        let group_load = load_filetypes_for_gui();
        let groups = group_load
            .groups
            .into_iter()
            .enumerate()
            .map(|(i, group)| GroupEditor::new(GroupId(i as u64 + 1), group))
            .collect::<Vec<_>>();
        let preset_load = load_presets_for_gui();
        let rich_template_load = load_rich_templates();
        let next_group_id = groups.len() as u64 + 1;
        Ok(Self {
            model: Controller::new(cwd, prefs, Arc::new(move || model_ctx.request_repaint()))?,
            tree: FileTree::default(),
            tree_widgets: Vec::new(),
            settings_path,
            settings_error,
            path: String::new(),
            submitted_text: None,
            destination: "tags_output.txt".into(),
            legacy_templates: LegacyTemplateSet::from_presets(preset_load.presets),
            rich_templates: rich_template_load.store,
            selected_templates: Vec::new(),
            template_variables: TemplateVariables::default(),
            composed_instructions: ComposedInstructions::default(),
            final_instructions: FinalInstructionState::default(),
            add_template_choice: None,
            template_search: String::new(),
            template_preview: None,
            template_action_status: None,
            groups,
            next_group_id,
            group: None,
            manage_templates: false,
            manage_groups: false,
            compact_tab: CompactTab::Files,
            center_tab: CenterTab::Preview,
            preview: PreviewState::default(),
            package_page: 0,
            duplicate_group: 0,
            skip_diagnostics_page: 0,
            group_can_save: group_load.can_save,
            group_save_status: group_load.issue,
            legacy_presets_can_edit: preset_load.can_edit,
            legacy_presets_can_save: preset_load.can_save,
            legacy_presets_save_status: preset_load.issue,
            rich_templates_can_save: rich_template_load.can_save,
            rich_templates_save_status: rich_template_load.issue,
            search: SearchPanel::new(Arc::new(move || search_ctx.request_repaint())),
            context_feedback: None,
            context_action_revision: 0,
            editor_executable: None,
            editor_status: None,
            context_launch: None,
        })
    }

    fn output(&self) -> PathBuf {
        PathBuf::from(self.destination.trim())
    }

    fn template_definitions(&self) -> Vec<TemplateDefinition> {
        self.legacy_templates
            .definitions()
            .into_iter()
            .chain(self.rich_templates.definitions())
            .collect()
    }

    fn current_template_variables(&self) -> TemplateVariables {
        let mut variables = self.template_variables.clone();
        variables.project_name = self
            .model
            .root
            .as_ref()
            .and_then(|root| root.path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Unknown project".into());
        let languages: Vec<_> = self
            .model
            .detection
            .languages
            .iter()
            .map(|language| language.label())
            .collect();
        variables.primary_language = match languages.as_slice() {
            [] => "Unknown".into(),
            [language] => (*language).to_owned(),
            _ => format!("Mixed — {}", languages.join(" + ")),
        };
        variables.selected_file_count = self.model.selection_count();
        variables
    }

    fn sync_instruction_composition(&mut self) {
        let available = self.template_definitions();
        let variables = self.current_template_variables();
        let composed = compose_templates(&available, &self.selected_templates, &variables);
        if self.final_instructions.sync_from_templates(&composed) {
            self.model.changed();
        }
        self.composed_instructions = composed;
    }

    fn load(&mut self, path: PathBuf) {
        self.submitted_text = Some(self.path.clone());
        self.model.load(path, &self.output());
    }

    fn browse(&mut self) {
        if let Some(path) = FileDialog::new()
            .set_directory(
                self.model
                    .root
                    .as_ref()
                    .map_or(&self.model.cwd, |root| &root.path),
            )
            .pick_folder()
        {
            self.path = path.display().to_string();
            self.load(path);
        }
    }

    fn browse_editor(&mut self) {
        let dialog = FileDialog::new().set_title("Choose a trusted editor executable");
        #[cfg(windows)]
        let dialog = dialog.add_filter("Windows executable", &["exe"]);
        if let Some(path) = dialog.pick_file() {
            match crate::utils::validate_editor_executable(&path) {
                Ok(path) => {
                    self.editor_executable = Some(path.clone());
                    self.editor_status = Some(format!(
                        "Trusted editor selected for this session: {}",
                        path.display()
                    ));
                }
                Err(error) => {
                    self.editor_status = Some(if self.editor_executable.is_some() {
                        format!("Editor selection rejected; previous selection retained: {error}")
                    } else {
                        format!("Editor not configured: {error}")
                    });
                }
            }
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let enabled = self.model.export.is_none() && !self.model.closing;
        ui.add_enabled_ui(enabled, |ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.path)
                    .id(egui::Id::new("project-path"))
                    .hint_text("Project directory")
                    .desired_width(f32::INFINITY),
            );
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            ui.horizontal_wrapped(|ui| {
                if ui.button("Load").clicked() || enter {
                    if let Some(path) = parse_path(&self.path) {
                        self.load(path);
                    } else {
                        self.model.input_error = Some("Enter a project directory.".into());
                    }
                }
                if ui.button("Browse…").clicked() {
                    self.browse();
                }
                if ui
                    .add_enabled(self.model.root.is_some(), egui::Button::new("Refresh"))
                    .clicked()
                {
                    self.model.refresh(&self.output());
                }
                ui.menu_button("Recent directories", |ui| {
                    if self.model.prefs.recent.is_empty() {
                        ui.label("No recent directories.");
                    }
                    for path in self.model.prefs.recent.clone() {
                        ui.horizontal(|ui| {
                            let unavailable =
                                self.model.unavailable.iter().any(|p| same_path(p, &path));
                            let label = if unavailable {
                                format!("{} (unavailable)", path.display())
                            } else {
                                path.display().to_string()
                            };
                            if ui.button(label).clicked() {
                                self.path = path.display().to_string();
                                self.load(path.clone());
                                ui.close_menu();
                            }
                            if ui.small_button("Remove").clicked() {
                                self.model.prefs.remove(&path);
                                self.model.unavailable.retain(|p| !same_path(p, &path));
                            }
                        });
                    }
                    if ui.button("Clear recent directories").clicked() {
                        self.model.prefs.recent.clear();
                        self.model.unavailable.clear();
                    }
                });
            });
        });
        if let Some(root) = &self.model.root {
            ui.label(format!("Active project: {}", root.path.display()));
        }
        if let Some(error) = &self.model.input_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        ui.horizontal_wrapped(|ui| {
            if self.model.is_scanning() {
                ui.spinner();
                if ui.small_button("Cancel discovery").clicked() {
                    self.model.cancel_scan();
                }
            }
            ui.label(format!(
                "{} · {} files known · {} selected{}",
                self.model.scan_status,
                self.model.counts.admitted_files,
                self.model.selection_count(),
                if self.model.discovery_complete() && !self.model.is_scanning() {
                    ""
                } else {
                    " · counts incomplete"
                }
            ));
        });
        if self.model.root.is_some() {
            ui.label(detection_summary(&self.model.detection));
            ui.collapsing("Detection evidence", |ui| {
                let projects = self
                    .model
                    .detection
                    .projects
                    .iter()
                    .map(|project| project.label())
                    .collect::<Vec<_>>();
                if projects.is_empty() {
                    ui.label("No project/build markers observed.");
                } else {
                    ui.label(format!("Project markers: {}", projects.join(", ")));
                }
                if self.model.detection.evidence.is_empty() {
                    ui.label("No source/support recommendations observed.");
                } else {
                    for evidence in self.model.detection.evidence.iter().take(8) {
                        ui.label(format!(
                            "{} — {}",
                            evidence.path.as_path().display(),
                            evidence.reason.description()
                        ));
                    }
                    let omitted = self
                        .model
                        .detection
                        .evidence
                        .len()
                        .saturating_sub(8)
                        .saturating_add(self.model.detection.omitted_evidence);
                    if omitted > 0 {
                        ui.label(format!(
                            "Evidence sample is bounded; {omitted} observation(s) omitted."
                        ));
                    }
                }
                if !self.model.detection.manifest_counts.is_empty() {
                    for (status, count) in &self.model.detection.manifest_counts {
                        ui.label(format!("{count} manifest(s): {}", status.description()));
                    }
                }
            });
        }
    }

    fn output_panel(&mut self, ui: &mut egui::Ui, shortcuts: bool) {
        ui.label("Output destination (relative to the launch directory)");
        let response =
            ui.add(egui::TextEdit::singleline(&mut self.destination).desired_width(f32::INFINITY));
        if response.changed() {
            self.model.changed();
        }
        if response.lost_focus() {
            self.model.destination_edited(&self.output());
        }
        let output = self.output();
        if ui
            .checkbox(&mut self.model.ai_text, "AI text v2 package")
            .changed()
        {
            self.model.changed();
        }
        let instructions_valid =
            self.final_instructions.is_custom() || self.composed_instructions.issues.is_empty();
        let mut action = None;
        let mut result_action = None;
        let mut cancel_result_action = false;
        ui.horizontal_wrapped(|ui| {
            let ready = self.model.can_export(&output) && instructions_valid;
            if ui
                .add_enabled(ready, egui::Button::new("Generate"))
                .clicked()
            {
                action = Some(false);
            }
            if ui
                .add_enabled(ready, egui::Button::new("Generate & Copy"))
                .clicked()
            {
                action = Some(true);
            }
            if ui
                .add_enabled(ready, egui::Button::new("Preview package"))
                .clicked()
            {
                self.model.start_package_preview(
                    output.clone(),
                    self.final_instructions.text().to_owned(),
                );
                self.compact_tab = CompactTab::Package;
                self.center_tab = CenterTab::Package;
                self.package_page = 0;
                self.duplicate_group = 0;
            }
            if self.model.preview_busy() {
                ui.spinner();
                if ui.button("Cancel preview").clicked() {
                    self.model.cancel_package_preview();
                }
            }
            if ready
                && shortcuts
                && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter))
            {
                action = Some(ui.input(|i| i.modifiers.shift));
            }
            if let Some(job) = &self.model.export {
                let stage = *job.stage.lock().unwrap();
                ui.label(match stage {
                    ExportStage::Preparing => "Preparing export…".into(),
                    ExportStage::Engine(Progress::Planning {
                        processed,
                        total: None,
                    }) => format!("Preparing… {processed} matching entries found; total unknown"),
                    ExportStage::Engine(Progress::Planning {
                        processed,
                        total: Some(total),
                    }) => format!("Preparing… {processed}/{total} selected entries checked"),
                    ExportStage::Engine(Progress::Analyzing { processed, total }) => {
                        format!("Analyzing duplicates… {processed}/{total} entries")
                    }
                    ExportStage::Engine(Progress::Rendering { processed, total }) => {
                        format!("Writing… {processed}/{total} selected entries processed")
                    }
                    ExportStage::Engine(Progress::Publishing) => {
                        "Finalizing and publishing…".into()
                    }
                    ExportStage::Copying => "Saved; copying output contents…".into(),
                });
                match stage {
                    ExportStage::Preparing
                    | ExportStage::Engine(Progress::Planning { total: None, .. })
                    | ExportStage::Engine(Progress::Publishing)
                    | ExportStage::Copying => {
                        ui.spinner();
                    }
                    ExportStage::Engine(Progress::Planning {
                        processed,
                        total: Some(total),
                    })
                    | ExportStage::Engine(Progress::Analyzing { processed, total })
                    | ExportStage::Engine(Progress::Rendering { processed, total }) => {
                        let fraction = if total == 0 {
                            1.0
                        } else {
                            (processed as f32 / total as f32).clamp(0.0, 1.0)
                        };
                        ui.add(
                            egui::ProgressBar::new(fraction)
                                .desired_width(110.0)
                                .text(format!("{processed}/{total}")),
                        );
                    }
                }
                if ui.button("Cancel").clicked() {
                    job.work.cancel.cancel();
                }
            }
        });
        if !instructions_valid {
            ui.colored_label(
                ui.visuals().error_fg_color,
                "Resolve template variables, or edit the final block in Custom mode, before previewing or generating.",
            );
            for issue in &self.composed_instructions.issues {
                ui.colored_label(ui.visuals().error_fg_color, issue.to_string());
            }
        }
        if let Some(copy) = action {
            self.model
                .generate(output, self.final_instructions.text().to_owned(), copy);
        }
        if self.model.closing {
            ui.label("Closing after background-work cleanup…");
        }
        if !self.model.export_status.is_empty() {
            ui.label(&self.model.export_status);
        }
        if let Some(feedback) = &self.context_feedback {
            ui.label(feedback);
        }
        if let Some(saved) = &self.model.saved {
            let result = &saved.summary;
            let skipped = result.detail.skips.len();
            let not_supplied = result.detail.selected.saturating_sub(
                result
                    .counts
                    .files_written
                    .saturating_add(result.detail.aliases.len()),
            );
            ui.label(format!(
                "Last successful artifact: {}",
                result.output_path.display(),
            ));
            ui.label(format!(
                "{} selected sources; {} bodies; {} aliases; {} skipped ({} not supplied, {} read skips); {} bytes ({}); completed in {:.2}s",
                result.detail.selected,
                result.counts.files_written,
                result.detail.aliases.len(),
                skipped,
                not_supplied,
                result.counts.files_skipped,
                result.detail.package_bytes,
                format_bytes(result.detail.package_bytes as u64),
                result.elapsed.as_secs_f64(),
            ));
            if saved.draft != self.model.draft {
                ui.label("Draft differs from this export; result actions still use the last successful artifact.");
            }
            match &result.clipboard {
                SecondaryStatus::NotRequested => {}
                SecondaryStatus::Succeeded => {
                    ui.label("Copied to clipboard.");
                }
                SecondaryStatus::Failed(error) => {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        format!("Saved, but clipboard copy failed: {error}"),
                    );
                }
            }
            if !result.detail.skips.is_empty() {
                show_skip_diagnostics(ui, &result.detail.skips, &mut self.skip_diagnostics_page);
            }
            ui.label("These actions use the last successful artifact and never regenerate output.");
            let result_actions_enabled = self.model.export.is_none()
                && self.model.result_action.is_none()
                && !self.model.closing;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(result_actions_enabled, egui::Button::new("Open file"))
                    .clicked()
                {
                    result_action = Some(ResultAction::OpenFile);
                }
                if ui
                    .add_enabled(
                        result_actions_enabled,
                        egui::Button::new("Open containing folder"),
                    )
                    .clicked()
                {
                    result_action = Some(ResultAction::OpenFolder);
                }
                if ui
                    .add_enabled(result_actions_enabled, egui::Button::new("Copy contents"))
                    .clicked()
                {
                    result_action = Some(ResultAction::CopyContents);
                }
                if ui
                    .add_enabled(result_actions_enabled, egui::Button::new("Copy path"))
                    .clicked()
                {
                    result_action = Some(ResultAction::CopyPath);
                }
                if self.model.result_action.is_some() && ui.button("Cancel action").clicked() {
                    cancel_result_action = true;
                }
            });
            if let Some(status) = &self.model.result_action_status {
                show_result_action_status(ui, status);
            }
        } else {
            ui.label("Generate an export to enable actions for the last successful artifact.");
        }
        if let Some(result_action) = result_action {
            self.model.run_result_action(result_action);
        }
        if cancel_result_action {
            self.model.cancel_result_action();
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        ui.heading("Context settings");
        let mut mode = self.model.summary_mode;
        egui::ComboBox::from_label("Project summary")
            .selected_text(mode.label())
            .show_ui(ui, |ui| {
                for option in crate::project_summary::Mode::ALL {
                    ui.selectable_value(&mut mode, option, option.label());
                }
            });
        if mode != self.model.summary_mode {
            self.model.summary_mode = mode;
            self.model.changed();
        }
        if ui
            .checkbox(
                &mut self.model.detect_duplicates,
                "Analyze exact duplicates (selected files)",
            )
            .changed()
        {
            self.model.changed();
        }
        if ui
            .add_enabled(
                self.model.detect_duplicates,
                egui::Checkbox::new(
                    &mut self.model.omit_duplicates,
                    "Omit equivalent duplicate bodies",
                ),
            )
            .changed()
        {
            self.model.changed();
        }
        let mut detail = self.model.global_detail();
        egui::ComboBox::from_label("Default detail")
            .selected_text(detail.label())
            .show_ui(ui, |ui| {
                for mode in Detail::ALL {
                    ui.selectable_value(&mut detail, mode, mode.label());
                }
            });
        if detail != self.model.global_detail() {
            if let Err(error) = self.model.set_global_detail(detail) {
                self.set_context_feedback(error);
            }
        }
        if ui
            .checkbox(
                &mut self.model.annotate_original_lines,
                "Annotate original source lines",
            )
            .changed()
        {
            self.model.changed();
        }
        ui.collapsing("Detail capabilities", |ui| {
            ui.label("All supported text: Full source and Path only. Rust (.rs): Compact, Outline and Public interface, with Full fallback if unsupported. Compact removes only blank lines between Rust items.");
            ui.label(crate::detail_transform::PUBLIC_NOTE);
            ui.label("Use Set detail in a file or folder’s tree menu to override the inherited mode. Excerpts require Full, Compact or Path only.");
        });
        if let Some(saved) = &self.model.saved {
            let report = &saved.summary.detail;
            ui.collapsing("Last saved detail report", |ui| {
                ui.label(format!("Selected source: {} bytes / {} lines → {} bytes / {} lines; {} package overhead bytes",
                    report.before.bytes, report.before.lines, report.after.bytes, report.after.lines, report.overhead_bytes));
                let row_height = ui.text_style_height(&egui::TextStyle::Body);
                egui::ScrollArea::vertical().max_height(240.0).show_rows(ui, row_height, report.files.len(), |ui, visible| {
                    for (key, file) in report.files.iter().skip(visible.start).take(visible.len()) {
                        let line = format!("{}: {} → {} · {} → {} bytes · {} → {} lines",
                            key.as_path().display(), file.requested.label(), file.actual.label(),
                            file.before.bytes, file.after.bytes, file.before.lines, file.after.lines);
                        ui.add(egui::Label::new(&line).truncate()).on_hover_text(format!(
                            "{line}\n{} package overhead bytes\n{}",
                            file.overhead_bytes, file.fallback.unwrap_or("Requested mode rendered")
                        ));
                    }
                });
            });
        }
        ui.label("Default selection");
        let before = self.group;
        egui::ComboBox::from_id_salt("group")
            .selected_text(
                self.group
                    .and_then(|id| self.groups.iter().find(|group| group.id == id))
                    .map_or("Auto", |g| g.group.name.as_str()),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.group, None, "Auto");
                for group in &self.groups {
                    ui.selectable_value(&mut self.group, Some(group.id), &group.group.name);
                }
            });
        if before != self.group {
            self.update_group();
        }
        if ui.small_button("Manage file types…").clicked() {
            self.manage_groups = true;
        }

        ui.separator();
        ui.heading("Source editor");
        ui.label(
            "Choose a trusted executable explicitly; it is stored for this session only. No project, PATH, CWD, or OS file-association default is inferred.",
        );
        if let Some(editor) = self.editor_executable.clone() {
            ui.label(editor.display().to_string());
            ui.horizontal_wrapped(|ui| {
                if ui.button("Change editor…").clicked() {
                    self.browse_editor();
                }
                if ui.button("Clear editor").clicked() {
                    self.editor_executable = None;
                    self.editor_status =
                        Some("No editor configured; file editor actions are disabled.".into());
                }
            });
        } else if ui.button("Choose trusted editor…").clicked() {
            self.browse_editor();
        }
        if let Some(status) = &self.editor_status {
            if status.starts_with("Editor not configured")
                || status.starts_with("Editor selection rejected")
                || status.starts_with("No editor configured")
            {
                ui.colored_label(ui.visuals().error_fg_color, status);
            } else {
                ui.label(status);
            }
        }

        ui.separator();
        egui::CollapsingHeader::new("AI instructions")
            .default_open(true)
            .show(ui, |ui| self.ai_instructions(ui));
    }

    fn ai_instructions(&mut self, ui: &mut egui::Ui) {
        ui.label(
            "Add legacy presets and rich templates in an explicit order. Templates never change file selection.",
        );
        if !self.legacy_presets_can_edit {
            if let Some(reason) = &self.legacy_presets_save_status {
                let color = if reason.starts_with("Could not") {
                    ui.visuals().error_fg_color
                } else {
                    ui.visuals().warn_fg_color
                };
                ui.colored_label(color, reason);
            }
        }
        let available = self.template_definitions();
        let mut choice = self.add_template_choice.clone();
        egui::ComboBox::from_id_salt("add-instruction-template")
            .selected_text(
                choice
                    .as_ref()
                    .and_then(|id| available.iter().find(|template| &template.id == id))
                    .map_or("Choose a template…".to_owned(), template_label),
            )
            .show_ui(ui, |ui| {
                for template in &available {
                    if !self
                        .selected_templates
                        .iter()
                        .any(|selected| selected.id == template.id)
                    {
                        ui.selectable_value(
                            &mut choice,
                            Some(template.id.clone()),
                            template_label(template),
                        );
                    }
                }
            });
        self.add_template_choice = choice;
        if ui
            .add_enabled(
                self.add_template_choice.is_some(),
                egui::Button::new("Add template to composition"),
            )
            .clicked()
        {
            if let Some(id) = self.add_template_choice.take() {
                add_selection(&mut self.selected_templates, id);
            }
        }
        if self.selected_templates.is_empty() {
            ui.label("No reusable templates selected.");
        } else {
            ui.label("Composition order");
            let labels: std::collections::HashMap<_, _> = available
                .iter()
                .map(|template| (template.id.clone(), template_label(template)))
                .collect();
            let mut remove = None;
            let mut reorder = None;
            for index in 0..self.selected_templates.len() {
                let id = self.selected_templates[index].id.clone();
                let label = labels
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| format!("Missing template {id:?}"));
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("{}. {label}", index + 1));
                    if matches!(&id, TemplateId::Legacy(_)) {
                        ui.checkbox(
                            &mut self.selected_templates[index].expand_legacy,
                            "Expand variables (legacy text is literal by default)",
                        );
                    } else {
                        ui.label("Rich placeholders expand as plain text.");
                    }
                    if ui
                        .add_enabled(index > 0, egui::Button::new("↑"))
                        .on_hover_text("Move this template earlier")
                        .clicked()
                    {
                        reorder = Some((index, index - 1));
                    }
                    if ui
                        .add_enabled(
                            index + 1 < self.selected_templates.len(),
                            egui::Button::new("↓"),
                        )
                        .on_hover_text("Move this template later")
                        .clicked()
                    {
                        reorder = Some((index, index + 1));
                    }
                    if ui.small_button("Remove").clicked() {
                        remove = Some(id.clone());
                    }
                });
            }
            if let Some((from, to)) = reorder {
                move_selection(&mut self.selected_templates, from, to);
            }
            if let Some(id) = remove {
                remove_selection(&mut self.selected_templates, &id);
            }
        }

        if ui.small_button("Manage templates…").clicked() {
            self.manage_templates = true;
        }
        if let Some(status) = &self.template_action_status {
            if status.starts_with("Could not") {
                ui.colored_label(ui.visuals().error_fg_color, status);
            } else {
                ui.label(status);
            }
        }

        ui.separator();
        let automatic = self.current_template_variables();
        ui.collapsing("Task fields and template variables", |ui| {
            ui.label(format!(
                "Automatic values: project {}, primary language {}, {} selected file entries before duplicate omission. Mixed projects show an explicit Mixed label listing every detected language in stable order.",
                automatic.project_name,
                automatic.primary_language,
                automatic.selected_file_count
            ));
            ui.label(
                "Plain substitutions: {{PROJECT_NAME}}, {{PRIMARY_LANGUAGE}}, {{TASK_DESCRIPTION}}, {{SELECTED_FILE_COUNT}}, {{OUTPUT_REQUIREMENTS}}, {{ACCEPTANCE_CRITERIA}}, {{CODING_CONSTRAINTS}}, {{PROJECT_INSTRUCTIONS}}, and {{ADDITIONAL_INSTRUCTIONS}}.",
            );
            ui.label(
                r"Escape a literal placeholder as `\{{PROJECT_NAME}}`. Unknown or incomplete placeholders are shown below and block template-driven generation. Values are plain text; no code or shell is evaluated.",
            );

            ui.label("Primary task / TASK_DESCRIPTION");
            ui.add(
                egui::TextEdit::multiline(&mut self.template_variables.task_description)
                    .desired_width(f32::INFINITY)
                    .desired_rows(2),
            );
            ui.label("Coding constraints / CODING_CONSTRAINTS");
            ui.add(
                egui::TextEdit::multiline(&mut self.template_variables.coding_constraints)
                    .desired_width(f32::INFINITY)
                    .desired_rows(2),
            );
            ui.label("Response format / OUTPUT_REQUIREMENTS");
            ui.add(
                egui::TextEdit::multiline(&mut self.template_variables.output_requirements)
                    .desired_width(f32::INFINITY)
                    .desired_rows(2),
            );
            ui.label("Project instructions / PROJECT_INSTRUCTIONS");
            ui.add(
                egui::TextEdit::multiline(&mut self.template_variables.project_instructions)
                    .desired_width(f32::INFINITY)
                    .desired_rows(2),
            );
            ui.label("Acceptance criteria / ACCEPTANCE_CRITERIA");
            ui.add(
                egui::TextEdit::multiline(&mut self.template_variables.acceptance_criteria)
                    .desired_width(f32::INFINITY)
                    .desired_rows(2),
            );
            ui.label("Free-form additional instructions / ADDITIONAL_INSTRUCTIONS");
            ui.add(
                egui::TextEdit::multiline(&mut self.template_variables.additional_instructions)
                    .desired_width(f32::INFINITY)
                    .desired_rows(3),
            );
        });

        if !self.composed_instructions.issues.is_empty() {
            if self.final_instructions.is_custom() {
                ui.label(
                    "The template-derived preview has unresolved entries; the current Custom text remains authoritative.",
                );
            } else {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    "Resolve these issues or edit the final text in Custom mode:",
                );
            }
            for issue in &self.composed_instructions.issues {
                ui.colored_label(ui.visuals().error_fg_color, issue.to_string());
            }
        }

        if self.final_instructions.is_custom() {
            ui.label("Custom text is authoritative; later template or variable changes will not replace it.");
        } else {
            ui.label("Template-driven text follows the selected templates and current variables.");
        }
        if ui.button("Rebuild from templates").clicked()
            && self
                .final_instructions
                .rebuild_from_templates(&self.composed_instructions)
        {
            self.model.changed();
        }
        ui.label("Final combined instructions (editable)");
        if ui
            .add(
                egui::TextEdit::multiline(self.final_instructions.text_mut())
                    .desired_width(f32::INFINITY)
                    .desired_rows(8),
            )
            .changed()
        {
            self.final_instructions.mark_custom();
            self.model.changed();
        }
        if self.final_instructions.is_custom() {
            ui.collapsing(
                "Current template-derived preview (not exported in Custom mode)",
                |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(160.0)
                        .show(ui, |ui| {
                            ui.label(&self.composed_instructions.text);
                        });
                },
            );
        }
    }

    fn update_group(&mut self) {
        self.model.set_group(
            self.group
                .and_then(|id| self.groups.iter().find(|group| group.id == id))
                .map(|g| g.group.extensions.clone()),
        );
    }

    fn sync_preview_target(&mut self, ctx: &egui::Context) {
        let root = self.model.root.clone();
        let focused_key = self.tree.focused().cloned();
        let target_key = focused_key
            .clone()
            .or_else(|| self.preview.selected_key.clone());
        let entry = target_key
            .as_ref()
            .and_then(|key| self.tree.entry(key))
            .cloned();
        let wake_ctx = ctx.clone();
        self.preview.sync(
            root.as_ref(),
            self.model.project_epoch(),
            self.model.catalog_epoch(),
            focused_key,
            entry.as_ref(),
            self.model.is_scanning(),
            Arc::new(move || wake_ctx.request_repaint()),
        );
        self.preview.poll();
    }

    fn open_preview_at(
        &mut self,
        key: RelativeKey,
        hit: Option<crate::preview_job::SearchLine>,
        ctx: &egui::Context,
    ) {
        if self.tree.entry(&key).is_none() {
            self.set_context_feedback(format!(
                "Cannot preview {} because it is not in the current catalog.",
                key.as_path().display()
            ));
            return;
        }
        self.tree.set_focused(Some(key.clone()));
        self.preview.request_search_jump(key, hit);
        self.compact_tab = CompactTab::Preview;
        self.center_tab = CenterTab::Preview;
        if !compact_layout(ctx.screen_rect().width()) {
            ctx.memory_mut(|memory| {
                memory.request_focus(tree_anchor_id(self.model.project_epoch()))
            });
        }
    }

    fn focus_search(&mut self, ctx: &egui::Context, advanced: bool) {
        self.search.focus_query(ctx, advanced);
        self.compact_tab = CompactTab::Search;
        self.center_tab = CenterTab::Search;
    }

    fn set_context_feedback(&mut self, message: impl Into<String>) {
        self.context_action_revision = self.context_action_revision.saturating_add(1);
        self.context_feedback = Some(message.into());
    }

    fn open_context_editor(&mut self, key: &RelativeKey, ctx: &egui::Context) {
        if self.context_launch.is_some() {
            return;
        }
        let Some(editor) = self.editor_executable.clone() else {
            self.set_context_feedback(
                "No trusted editor is configured; choose one in Context settings first.",
            );
            return;
        };
        let Some(root) = self.model.root.clone() else {
            self.set_context_feedback("No active project is available for editor launch.");
            return;
        };
        let Some(entry) = self.tree.entry(key).cloned() else {
            self.set_context_feedback(format!(
                "Cannot open {} because it is no longer in the catalog.",
                key.as_path().display()
            ));
            return;
        };
        if entry.kind != EntryKind::File || entry.state != EntryState::Admitted {
            self.set_context_feedback(format!(
                "Cannot open {} because it is not an eligible source file.",
                key.as_path().display()
            ));
            return;
        }

        let description = format!("configured editor for {}", key.as_path().display());
        let worker_editor = editor;
        let worker_entry = entry;
        let worker_root = root;
        let wake_ctx = ctx.clone();
        let project_epoch = self.model.project_epoch();
        match Job::start(
            Arc::new(move || wake_ctx.request_repaint()),
            move |cancel| dispatch_editor(&worker_root, &worker_entry, &worker_editor, cancel),
        ) {
            Ok(work) => {
                self.set_context_feedback(format!("Launching {description}…"));
                self.context_launch = Some(ContextLaunchJob {
                    project_epoch,
                    action_revision: self.context_action_revision,
                    description,
                    work,
                });
            }
            Err(error) => self.set_context_feedback(format!(
                "Could not start the configured editor for {}: {error}",
                key.as_path().display()
            )),
        }
    }

    fn open_context_folder(&mut self, key: &RelativeKey, is_directory: bool, ctx: &egui::Context) {
        if self.context_launch.is_some() {
            return;
        }
        let Some(root) = self.model.root.clone() else {
            self.set_context_feedback("No active project is available for folder launch.");
            return;
        };
        let path = context_folder_path(&root.path, key, is_directory);
        let key = key.clone();
        let wake_ctx = ctx.clone();
        let project_epoch = self.model.project_epoch();
        let description = format!("file manager for {}", path.display());
        match Job::start(
            Arc::new(move || wake_ctx.request_repaint()),
            move |cancel| {
                dispatch_context_folder(
                    &root,
                    &key,
                    is_directory,
                    cancel,
                    crate::utils::open_folder_with_default,
                )
            },
        ) {
            Ok(work) => {
                self.set_context_feedback(format!("Launching {description}…"));
                self.context_launch = Some(ContextLaunchJob {
                    project_epoch,
                    action_revision: self.context_action_revision,
                    description,
                    work,
                });
            }
            Err(error) => {
                self.set_context_feedback(format!(
                    "Could not start the file manager for {}: {error}",
                    path.display()
                ));
            }
        }
    }

    fn poll_context_launch(&mut self) {
        let result = self.context_launch.as_ref().and_then(|job| job.work.poll());
        let Some(result) = result else {
            return;
        };
        let Some(job) = self.context_launch.take() else {
            return;
        };
        if job.action_revision != self.context_action_revision {
            return;
        }
        if job.project_epoch != self.model.project_epoch() {
            self.context_feedback = None;
            self.context_action_revision = self.context_action_revision.saturating_add(1);
            return;
        }
        self.set_context_feedback(match result.and_then(|result| result) {
            Ok(()) => format!("Launch accepted: {}.", job.description),
            Err(error) => format!("Could not launch {}: {error}", job.description),
        });
    }

    fn copy_context_path(&mut self, key: &RelativeKey, absolute: bool) {
        let path = if absolute {
            self.model
                .root
                .as_ref()
                .map(|root| root.path.join(key.as_path()))
        } else {
            Some(key.as_path().to_owned())
        };
        let label = if absolute { "absolute" } else { "relative" };
        let result = path
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no active project"))
            .and_then(|path| {
                let text = path.to_str().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "path cannot be represented as clipboard text",
                    )
                })?;
                crate::utils::copy_text_to_clipboard(text)
            });
        self.set_context_feedback(match result {
            Ok(()) => format!("Copied {label} path for {}.", key.as_path().display()),
            Err(error) => format!("Could not copy {label} path: {error}"),
        });
    }

    fn files(&mut self, ui: &mut egui::Ui) {
        ui.heading("Project files");
        ui.label("Check files to include. Drop a folder to load it, or files to select them.");
        ui.horizontal(|ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.tree.filter_text)
                    .id(egui::Id::new("project-tree-filter"))
                    .hint_text("Filter filenames or paths (tree only)")
                    .desired_width(f32::INFINITY),
            );
            if response.changed() {
                let text = self.tree.filter_text.clone();
                self.tree.set_filter(text);
            }
            if ui
                .add_enabled(
                    !self.tree.filter_text.is_empty(),
                    egui::Button::new("Clear filter"),
                )
                .clicked()
            {
                self.tree.set_filter(String::new());
            }
        });
        if ui
            .add_enabled(
                self.model.has_manual_choices(),
                egui::Button::new("Reset to recommended selection"),
            )
            .clicked()
        {
            self.model.reset_to_recommended();
        }

        self.sync_tree();
        self.tree_keyboard(ui.ctx());
        self.sync_preview_target(ui.ctx());
        let totals = self.tree.totals();
        let complete = self.tree.is_complete();
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{} selected / {} eligible files · {} selected bytes known{}",
                totals.selected_files,
                totals.eligible_files,
                format_bytes(totals.selected_bytes),
                if complete {
                    ""
                } else {
                    " · counts incomplete"
                }
            ));
            if !complete {
                ui.label("Folder choices also apply to eligible files discovered later.");
            }
        });

        self.tree.prepare_projection();
        let row_count = self.tree.visible_rows().len();
        let project_epoch = self.model.project_epoch();
        let pending_scroll_key = self.tree.scroll_target().cloned();
        let pending_scroll_index = pending_scroll_key
            .as_ref()
            .and_then(|key| self.tree.projected_index(key));
        if pending_scroll_key.is_some() && pending_scroll_index.is_none() {
            self.tree.clear_scroll_target();
        }
        if row_count == 0 {
            if self.model.rows.is_empty() {
                ui.label("No project entries discovered yet.");
            } else {
                ui.label("No files or folders match this tree filter.");
            }
            #[cfg(test)]
            self.tree.record_rendered_range(0..0);
            self.reconcile_tree_focus(ui.ctx(), Vec::new());
            return;
        }

        let mut actions = Vec::new();
        let mut rendered_widgets = Vec::new();
        let editor_configured = self.editor_executable.is_some();
        let _rendered_range = {
            let visible = self.tree.visible_rows();
            let tree = &self.tree;
            let model = &self.model;
            let scroll_output = egui::ScrollArea::vertical().show_rows(
                ui,
                ROW_HEIGHT,
                visible.len(),
                |ui, range| {
                    if let Some(target_index) = pending_scroll_index {
                        if !range.contains(&target_index) {
                            let row_step = ROW_HEIGHT + ui.spacing().item_spacing.y;
                            let content_top = ui.max_rect().top() - range.start as f32 * row_step;
                            let target_rect = egui::Rect::from_min_size(
                                egui::pos2(
                                    ui.max_rect().left(),
                                    content_top + target_index as f32 * row_step,
                                ),
                                egui::vec2(1.0, ROW_HEIGHT),
                            );
                            ui.scroll_to_rect(target_rect, Some(egui::Align::Center));
                        }
                    }
                    let rendered = range.clone();
                    for index in range {
                        let row = &visible[index];
                        let counts = tree.counts_for(&row.key);
                        let entry = tree.entry(&row.key);
                        let selected = model.selected(&row.key);
                        let folder_rule = model.folder_rule(&row.key);
                        let selectable_file = model.selectable_file(&row.key);
                        let selectable_folder = model.selectable_folder(&row.key);
                        let can_select_empty_folder = selectable_folder
                            && counts.eligible_files == 0
                            && (!complete || folder_rule.is_some());
                        let mut row_text = tree_row_text(
                            row,
                            entry,
                            counts,
                            selected,
                            model.selection_source(&row.key),
                            folder_rule,
                            complete,
                        );
                        let mut tooltip = tree_row_tooltip(
                            row,
                            entry,
                            counts,
                            selected,
                            model.selection_source(&row.key),
                            folder_rule,
                            complete,
                        );
                        let detail_override = model.detail_override(&row.key, row.directory);
                        if selected && !row.directory {
                            let description = model.detail_description(&row.key);
                            row_text.push_str(&format!(" · {}", model.effective_detail(&row.key).label()));
                            tooltip.push_str(&format!("\nCoverage: {}\nDetail: {description}",
                                if model.excerpt(&row.key).is_some() { "Excerpts" } else { "Whole file" }));
                        }
                        if let Some(detail) = detail_override {
                            tooltip.push_str(&format!("\nDetail override: {}", detail.label()));
                            if row.directory { row_text.push_str(&format!(" · {}", detail.label())); }
                        }
                        let row_click_id = tree_row_click_id(project_epoch, &row.key);
                        let width = ui.available_width();
                        ui.push_id(tree_row_scope_id(project_epoch, &row.key), |row_scope| {
                            row_scope.allocate_ui_with_layout(
                                egui::vec2(width, ROW_HEIGHT),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |row_ui| {
                                    row_ui.style_mut().wrap_mode =
                                        Some(egui::TextWrapMode::Truncate);
                                    row_ui.add_space((row.depth as f32) * 14.0);

                                    let mut focus_row = false;
                                    if row.directory {
                                        if row.has_children {
                                            let symbol = if row.expanded { "▾" } else { "▸" };
                                            let response = tree_expander(
                                                row_ui,
                                                tree_control_id(
                                                    project_epoch,
                                                    &row.key,
                                                    "folder-expander",
                                                ),
                                                symbol,
                                            );
                                            track_tree_widget(
                                                &response,
                                                &row.key,
                                                project_epoch,
                                                &mut rendered_widgets,
                                            );
                                            if response.clicked() {
                                                actions.push(TreeAction::ToggleExpansion(
                                                    row.key.clone(),
                                                ));
                                                focus_row = true;
                                            }
                                        } else {
                                            row_ui.add_space(18.0);
                                        }

                                        let state = counts.tri_state();
                                        let pending_rule =
                                            counts.eligible_files == 0 && folder_rule.is_some();
                                        let mut checked = state == TriState::All
                                            || (counts.eligible_files == 0
                                                && folder_rule == Some(true));
                                        let enabled = selectable_folder
                                            && (counts.eligible_files > 0
                                                || can_select_empty_folder);
                                        let response = tree_checkbox(
                                            row_ui,
                                            tree_control_id(
                                                project_epoch,
                                                &row.key,
                                                "folder-checkbox",
                                            ),
                                            &mut checked,
                                            state == TriState::Partial || pending_rule,
                                            enabled,
                                        );
                                        track_tree_widget(
                                            &response,
                                            &row.key,
                                            project_epoch,
                                            &mut rendered_widgets,
                                        );
                                        if response.changed() {
                                            actions.push(TreeAction::FolderSelection {
                                                key: row.key.clone(),
                                                include: folder_selection_target(
                                                    counts,
                                                    folder_rule,
                                                ),
                                            });
                                            focus_row = true;
                                        }
                                    } else {
                                        row_ui.add_space(18.0);
                                        if let Some(entry) = entry {
                                            if entry.kind == EntryKind::File {
                                                let mut checked = selected;
                                                let response = tree_checkbox(
                                                    row_ui,
                                                    tree_control_id(
                                                        project_epoch,
                                                        &row.key,
                                                        "file-checkbox",
                                                    ),
                                                    &mut checked,
                                                    false,
                                                    selectable_file,
                                                );
                                                track_tree_widget(
                                                    &response,
                                                    &row.key,
                                                    project_epoch,
                                                    &mut rendered_widgets,
                                                );
                                                if response.changed() {
                                                    actions.push(TreeAction::FileSelection {
                                                        key: row.key.clone(),
                                                        include: checked,
                                                    });
                                                    focus_row = true;
                                                }
                                            } else {
                                                let mut unchecked = false;
                                                let response = tree_checkbox(
                                                    row_ui,
                                                    tree_control_id(
                                                        project_epoch,
                                                        &row.key,
                                                        "unsupported-checkbox",
                                                    ),
                                                    &mut unchecked,
                                                    false,
                                                    false,
                                                );
                                                track_tree_widget(
                                                    &response,
                                                    &row.key,
                                                    project_epoch,
                                                    &mut rendered_widgets,
                                                );
                                            }
                                        } else {
                                            let mut unchecked = false;
                                            let response = tree_checkbox(
                                                row_ui,
                                                tree_control_id(
                                                    project_epoch,
                                                    &row.key,
                                                    "missing-checkbox",
                                                ),
                                                &mut unchecked,
                                                false,
                                                false,
                                            );
                                            track_tree_widget(
                                                &response,
                                                &row.key,
                                                project_epoch,
                                                &mut rendered_widgets,
                                            );
                                        }
                                    }

                                    let label = row_ui.add_sized(
                                        [row_ui.available_width(), ROW_HEIGHT],
                                        egui::Label::new(row_text.as_str()).truncate(),
                                    );
                                    let response = row_ui
                                        .interact(label.rect, row_click_id, tree_click_sense())
                                        .on_hover_text(tooltip);
                                    track_tree_widget(
                                        &response,
                                        &row.key,
                                        project_epoch,
                                        &mut rendered_widgets,
                                    );
                                    let has_catalog_entry = entry.is_some();
                                    let file_entry = entry.is_some_and(|entry| {
                                        entry.kind == EntryKind::File
                                    });
                                    let directory_entry = entry.is_some_and(|entry| {
                                        entry.kind == EntryKind::Directory
                                    });
                                    response.context_menu(|menu| {
                                        menu.label(row.key.as_path().display().to_string());
                                        menu.separator();
                                        let selectable = if row.directory {
                                            selectable_folder
                                        } else {
                                            selectable_file
                                        };
                                        let selection_action = |actions: &mut Vec<TreeAction>,
                                                                include: bool| {
                                            actions.push(TreeAction::Focus(row.key.clone()));
                                            if row.directory {
                                                actions.push(TreeAction::FolderSelection {
                                                    key: row.key.clone(),
                                                    include,
                                                });
                                            } else {
                                                actions.push(TreeAction::FileSelection {
                                                    key: row.key.clone(),
                                                    include,
                                                });
                                            }
                                        };
                                        let include_label = if model.excerpt(&row.key).is_some() {
                                            "Convert to whole current file"
                                        } else {
                                            "Include"
                                        };
                                        if menu
                                            .add_enabled(selectable, egui::Button::new(include_label))
                                            .clicked()
                                        {
                                            selection_action(&mut actions, true);
                                            menu.close_menu();
                                        }
                                        if menu
                                            .add_enabled(selectable, egui::Button::new("Exclude"))
                                            .clicked()
                                        {
                                            selection_action(&mut actions, false);
                                            menu.close_menu();
                                        }
                                        if menu
                                            .add_enabled(
                                                selectable,
                                                egui::Button::new("Include only this"),
                                            )
                                            .clicked()
                                        {
                                            actions.push(TreeAction::Focus(row.key.clone()));
                                            actions.push(TreeAction::IncludeOnly(row.key.clone()));
                                            menu.close_menu();
                                        }
                                        if menu
                                            .add_enabled(
                                                file_entry && selectable_file,
                                                egui::Button::new("Preview"),
                                            )
                                            .clicked()
                                        {
                                            actions.push(TreeAction::Preview(row.key.clone()));
                                            menu.close_menu();
                                        }
                                        if file_entry {
                                            let editor_button = if editor_configured {
                                                "Open in configured editor"
                                            } else {
                                                "Open in default editor (choose editor in Settings)"
                                            };
                                            if menu
                                                .add_enabled(
                                                    editor_configured && selectable_file,
                                                    egui::Button::new(editor_button),
                                                )
                                                .on_hover_text(
                                                    "Only an explicitly selected absolute executable is launched; no OS file association is used.",
                                                )
                                                .clicked()
                                            {
                                                actions.push(TreeAction::Focus(row.key.clone()));
                                                actions.push(TreeAction::OpenEditor(row.key.clone()));
                                                menu.close_menu();
                                            }
                                        }
                                        if menu
                                            .add_enabled(
                                                has_catalog_entry
                                                    && matches!(
                                                        entry.map(|entry| entry.kind),
                                                        Some(EntryKind::File | EntryKind::Directory)
                                                    ),
                                                egui::Button::new("Open containing folder"),
                                            )
                                            .clicked()
                                        {
                                            actions.push(TreeAction::Focus(row.key.clone()));
                                            actions.push(TreeAction::OpenFolder {
                                                key: row.key.clone(),
                                                is_directory: row.directory,
                                            });
                                            menu.close_menu();
                                        }
                                        if menu.button("Copy relative path").clicked() {
                                            actions.push(TreeAction::Focus(row.key.clone()));
                                            actions.push(TreeAction::CopyPath {
                                                key: row.key.clone(),
                                                absolute: false,
                                            });
                                            menu.close_menu();
                                        }
                                        if menu.button("Copy absolute path").clicked() {
                                            actions.push(TreeAction::Focus(row.key.clone()));
                                            actions.push(TreeAction::CopyPath {
                                                key: row.key.clone(),
                                                absolute: true,
                                            });
                                            menu.close_menu();
                                        }
                                        if selectable {
                                            menu.menu_button("Set detail", |menu| {
                                                let inherit = format!("Inherit ({})", model.inherited_detail(&row.key).label());
                                                for mode in std::iter::once(None).chain(Detail::ALL.map(Some)) {
                                                    let label = mode.map_or(inherit.as_str(), |mode| mode.label());
                                                    if menu.selectable_label(detail_override == mode, label).clicked() {
                                                        actions.push(TreeAction::Detail { key: row.key.clone(), directory: row.directory, mode });
                                                        menu.close_menu();
                                                    }
                                                }
                                            });
                                        }
                                        if row.directory
                                            && menu
                                                .add_enabled(
                                                    directory_entry,
                                                    egui::Button::new("Search within directory…"),
                                                )
                                                .clicked()
                                        {
                                            actions.push(TreeAction::Focus(row.key.clone()));
                                            actions.push(TreeAction::SearchScope(row.key.clone()));
                                            menu.close_menu();
                                        }
                                    });
                                    if tree.focused() == Some(&row.key) {
                                        row_ui.painter().rect_stroke(
                                            label.rect.shrink(1.0),
                                            1.0,
                                            row_ui.visuals().selection.stroke,
                                        );
                                    }
                                    if response.clicked() {
                                        focus_row = true;
                                    }
                                    if focus_row {
                                        actions.push(TreeAction::Focus(row.key.clone()));
                                    }
                                },
                            );
                        });
                    }
                    rendered
                },
            );
            scroll_output
        };
        #[cfg(test)]
        self.tree
            .record_rendered_range(_rendered_range.inner.clone());
        if pending_scroll_key.is_some() {
            self.tree.clear_scroll_target();
        }

        // A full-window focus anchor prevents egui's directional fallback
        // during its first focus-lock pass. The native-key focus remains in
        // FileTree while the visible row draws its marker.
        let anchor_id = tree_anchor_id(project_epoch);
        let anchor_response = ui.interact(
            ui.ctx().screen_rect(),
            anchor_id,
            if self.manage_groups || self.manage_templates {
                egui::Sense::hover()
            } else {
                egui::Sense::focusable_noninteractive()
            },
        );
        if self.manage_groups || self.manage_templates {
            ui.ctx()
                .memory_mut(|memory| memory.surrender_focus(anchor_id));
        }
        if anchor_response.has_focus() {
            ui.ctx().memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    anchor_id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                );
            });
        }

        for action in actions {
            match action {
                TreeAction::Focus(key) => {
                    self.tree.set_focused(Some(key.clone()));
                    ui.ctx()
                        .memory_mut(|memory| memory.request_focus(anchor_id));
                }
                TreeAction::ToggleExpansion(key) => self.tree.toggle_expanded(&key),
                TreeAction::FileSelection { key, include } => self.model.choose(key, include),
                TreeAction::Detail {
                    key,
                    directory,
                    mode,
                } => match self.model.set_detail_override(key, directory, mode) {
                    Ok(()) => self.set_context_feedback("Export detail updated."),
                    Err(error) => self.set_context_feedback(error),
                },
                TreeAction::FolderSelection { key, include } => {
                    self.model.choose_folder(key, include)
                }
                TreeAction::IncludeOnly(key) => self.model.include_only(&key),
                TreeAction::Preview(key) => self.open_preview_at(key, None, ui.ctx()),
                TreeAction::OpenEditor(key) => self.open_context_editor(&key, ui.ctx()),
                TreeAction::OpenFolder { key, is_directory } => {
                    self.open_context_folder(&key, is_directory, ui.ctx())
                }
                TreeAction::CopyPath { key, absolute } => self.copy_context_path(&key, absolute),
                TreeAction::SearchScope(key) => {
                    self.search.set_subtree_scope(key, &self.model);
                    self.focus_search(ui.ctx(), false);
                }
            }
        }
        self.reconcile_tree_focus(ui.ctx(), rendered_widgets);
        self.sync_tree();
        self.sync_preview_target(ui.ctx());
    }

    fn package_view(&mut self, ui: &mut egui::Ui, duplicates: bool) {
        ui.heading(if duplicates {
            "Selected-file duplicate groups"
        } else {
            "Assembled package preview"
        });
        if let Some(error) = &self.model.package_preview_error {
            ui.label(error);
        }
        if self.model.preview_busy() {
            ui.label("Preparing a new snapshot…");
        }
        if duplicates {
            self.duplicate_groups(ui);
            return;
        }
        let Some((draft, revision, preview)) = &self.model.package_preview else {
            ui.label("Use Preview package to render a snapshot and analyze selected files.");
            return;
        };
        let current = self.model.preview_is_current();
        if !current {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Stale snapshot; request a new preview.",
            );
        } else {
            ui.label(format!("Draft {draft}, discovery revision {revision}. Export rereads disk; refresh after external edits."));
        }
        ui.label(format!(
            "{} total bytes; {} previewed",
            preview.total_bytes, preview.retained_bytes
        ));
        if preview.skipped > 0 {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!(
                    "Partial package: {} selected inputs not supplied.",
                    preview.skipped
                ),
            );
        }
        if preview.retained_bytes < preview.total_bytes {
            ui.label("Preview capped; export writes the complete package.");
        }
        self.package_page = self.package_page.min(preview.pages.len().saturating_sub(1));
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.package_page > 0, egui::Button::new("Previous"))
                .clicked()
            {
                self.package_page -= 1;
            }
            ui.label(format!(
                "Page {} / {}",
                self.package_page + 1,
                preview.pages.len()
            ));
            if ui
                .add_enabled(
                    self.package_page + 1 < preview.pages.len(),
                    egui::Button::new("Next"),
                )
                .clicked()
            {
                self.package_page += 1;
            }
        });
        if let Some(mut page) = preview.pages.get(self.package_page).map(String::as_str) {
            egui::ScrollArea::both()
                .id_salt(("package-page", self.package_page))
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut page)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY),
                    );
                });
        }
    }

    fn duplicate_groups(&mut self, ui: &mut egui::Ui) {
        let Some((groups, current)) = self.model.duplicate_groups() else {
            ui.label("Preview or generate a package to analyze selected files.");
            return;
        };
        if !current {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Stale groups; preview or generate again.",
            );
        }
        if groups.is_empty() {
            ui.label("No verified duplicate groups in this snapshot (analysis must be enabled).");
            return;
        }
        ui.label("Only selected, usable inputs are compared. Choose a preferred representative; different coverage or detail stays separate. Refresh after external edits.");
        self.duplicate_group = self.duplicate_group.min(groups.len() - 1);
        ui.add(
            egui::Slider::new(&mut self.duplicate_group, 0..=groups.len() - 1).text("Group index"),
        );
        let group = &groups[self.duplicate_group];
        let mut preference = None;
        egui::ScrollArea::vertical()
            .id_salt("duplicate-members")
            .show_rows(
                ui,
                ui.spacing().interact_size.y,
                group.len(),
                |ui, range| {
                    for key in &group[range] {
                        let preferred = self.model.preferred_representative(key);
                        if ui
                            .add_enabled(
                                current,
                                egui::Button::new(crate::project_summary::path(key))
                                    .selected(preferred),
                            )
                            .clicked()
                        {
                            preference = Some(key.clone());
                        }
                    }
                },
            );
        if let Some(key) = preference {
            let group = group.clone();
            self.model.prefer_representative(&group, key);
        }
    }

    fn preview(&mut self, ui: &mut egui::Ui) {
        ui.heading("Source preview");
        let Some(key) = self.preview.selected_key.clone() else {
            ui.label("Select a file in the project tree to inspect its original source.");
            return;
        };
        let Some(entry) = self.tree.entry(&key).cloned() else {
            if let Some(issue) = &self.preview.issue {
                ui.colored_label(ui.visuals().warn_fg_color, issue);
            } else {
                ui.label("This path is not present in the current catalog.");
            }
            return;
        };

        ui.heading(key.as_path().display().to_string());
        if entry.kind == EntryKind::File {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Type: {}", file_type(&entry)));
                ui.label(format!(
                    "Known size: {}",
                    entry.bytes.map_or_else(|| "unknown".into(), format_bytes)
                ));
                if entry.state == EntryState::Admitted {
                    let mut included = self.model.selected(&key);
                    if ui.checkbox(&mut included, "Include in output").changed() {
                        self.model.choose(key.clone(), included);
                        self.sync_tree();
                    }
                    ui.label(format!(
                        "Selection: {}",
                        selection_source_label(self.model.selection_source(&key))
                    ));
                    ui.label(format!(
                        "Export detail: {}",
                        self.model.detail_description(&key)
                    ));
                } else {
                    ui.label(format!(
                        "{} — {}",
                        entry_state_label(entry.state),
                        reason_label(&entry.reason)
                    ));
                }
            });
            if !entry.detection.recommendations.is_empty() {
                ui.label(format!(
                    "Recommendations: {}",
                    entry
                        .detection
                        .recommendations
                        .iter()
                        .map(|reason| reason.description())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        } else if entry.kind == EntryKind::Directory {
            let counts = self.tree.counts_for(&key);
            ui.label(format!(
                "Folder · {} eligible descendants · {} selected · {} known",
                counts.eligible_files,
                counts.selected_files,
                format_bytes(counts.known_bytes)
            ));
            ui.label(reason_label(&entry.reason));
        } else {
            ui.label(format!(
                "{} — {}",
                entry_state_label(entry.state),
                reason_label(&entry.reason)
            ));
        }

        match self.preview.status {
            PreviewLoadStatus::Empty => {
                ui.label("Select an eligible file row to load a bounded source preview.");
            }
            PreviewLoadStatus::Waiting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Waiting for discovery to revalidate this preview…");
                });
            }
            PreviewLoadStatus::Loading => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Reading a bounded source preview…");
                });
            }
            PreviewLoadStatus::Ready => {}
            PreviewLoadStatus::Unavailable | PreviewLoadStatus::Failed => {
                if let Some(issue) = &self.preview.issue {
                    ui.colored_label(ui.visuals().warn_fg_color, issue);
                }
                if let Some(notice) = &self.preview.jump_notice {
                    ui.colored_label(ui.visuals().warn_fg_color, notice);
                }
                if entry.kind == EntryKind::File
                    && entry.state == EntryState::Admitted
                    && ui.button("Retry preview").clicked()
                {
                    self.preview.retry();
                    self.sync_preview_target(ui.ctx());
                }
            }
        }
        if let Some(document) = self.preview.document.as_ref() {
            if self.preview.status != PreviewLoadStatus::Ready {
                return;
            }
            ui.horizontal_wrapped(|ui| {
                if document.truncated {
                    ui.label(format!(
                        "Showing {} of {} bytes; preview and copy are limited to this prefix ({} loaded original lines).",
                        format_bytes(document.preview_bytes as u64),
                        format_bytes(document.source_bytes),
                        document.line_count
                    ));
                } else {
                    ui.label(format!(
                        "Full source · {} bytes · {} original lines",
                        format_bytes(document.source_bytes),
                        document.line_count
                    ));
                }
            });

            let text_id =
                preview_text_id(self.model.project_epoch(), self.model.catalog_epoch(), &key);
            let line_id =
                preview_line_input_id(self.model.project_epoch(), self.model.catalog_epoch(), &key);
            let selected_range = egui::TextEdit::load_state(ui.ctx(), text_id)
                .and_then(|state| preview_selection_range(&document.text, &state));
            let mut request_jump = false;
            let mut copy_selection = false;
            ui.horizontal_wrapped(|ui| {
                ui.label("Original line");
                let line_response = ui.add(
                    egui::TextEdit::singleline(&mut self.preview.line_input)
                        .id(line_id)
                        .desired_width(72.0)
                        .hint_text("1-based"),
                );
                if ui.button("Go to line").clicked()
                    || (line_response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter)))
                {
                    request_jump = true;
                }
                if ui
                    .add_enabled(
                        selected_range.is_some(),
                        egui::Button::new("Copy selected text"),
                    )
                    .clicked()
                {
                    copy_selection = true;
                }
                ui.label("Ctrl+C also copies a text selection.");
            });
            if request_jump {
                match self.preview.line_input.trim().parse::<usize>() {
                    Ok(line) if line > 0 && line <= document.line_count => {
                        self.preview.pending_line = Some(line);
                        self.preview.pending_line_key = Some(key.clone());
                        self.preview.jump_notice = None;
                    }
                    Ok(line) if line > document.line_count => {
                        self.preview.jump_notice = Some(format!(
                            "Line {line} is outside the {} lines currently available in this bounded preview.",
                            document.line_count
                        ));
                    }
                    _ => {
                        self.preview.jump_notice =
                            Some("Enter a positive, one-based original line number.".into());
                    }
                }
            }
            if copy_selection {
                let result = selected_range
                    .as_ref()
                    .map(|range| &document.text[range.clone()])
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "no source text is selected")
                    })
                    .and_then(crate::utils::copy_text_to_clipboard);
                self.preview.copy_status = Some(match result {
                    Ok(()) => "Selected source text copied.".into(),
                    Err(error) => format!("Could not copy selected source text: {error}"),
                });
            }
            if let Some(notice) = &self.preview.jump_notice {
                ui.colored_label(ui.visuals().warn_fg_color, notice);
            }
            if let Some(status) = &self.preview.copy_status {
                ui.label(status);
            }

            let pending_line = self
                .preview
                .pending_line
                .filter(|_| self.preview.pending_line_key.as_ref() == Some(&key));
            let mut invalid_jump = false;
            if let Some(line) = pending_line {
                if let Some(byte_offset) = original_line_offset(&document.text, line) {
                    let character_index = document.text[..byte_offset].chars().count();
                    let mut state =
                        egui::TextEdit::load_state(ui.ctx(), text_id).unwrap_or_default();
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(
                            egui::text::CCursor::new(character_index),
                        )));
                    state.store(ui.ctx(), text_id);
                    ui.ctx().memory_mut(|memory| memory.request_focus(text_id));
                } else {
                    self.preview.jump_notice = Some(format!(
                        "Line {line} is outside the original lines currently loaded in the preview."
                    ));
                    invalid_jump = true;
                }
            }

            let text = document.text.as_str();
            let highlights = &document.highlights;
            let mut layouter = |ui: &egui::Ui, text: &str, wrap_width: f32| {
                preview_layouter(ui, text, highlights, wrap_width)
            };
            let mut read_only_text = text;
            let mut jumped = false;
            let project_epoch = self.model.project_epoch();
            egui::ScrollArea::vertical()
                .id_salt(("source-preview-scroll", project_epoch, key.as_path()))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let output = egui::TextEdit::multiline(&mut read_only_text)
                        .id(text_id)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(ui.available_width())
                        .layouter(&mut layouter)
                        .show(ui);
                    if let Some(line) = pending_line {
                        if let Some(byte_offset) = original_line_offset(text, line) {
                            let character_index = text[..byte_offset].chars().count();
                            let cursor = output
                                .galley
                                .pos_from_ccursor(egui::text::CCursor::new(character_index));
                            let target = cursor.translate(output.galley_pos.to_vec2());
                            ui.scroll_to_rect(target, Some(egui::Align::Center));
                            jumped = true;
                        }
                    }
                });
            if jumped {
                self.preview.pending_line = None;
                self.preview.pending_line_key = None;
            }
            if invalid_jump {
                self.preview.pending_line = None;
                self.preview.pending_line_key = None;
            }
        } else if entry.kind == EntryKind::File
            && entry.state == EntryState::Admitted
            && self.preview.status == PreviewLoadStatus::Empty
        {
            ui.label("Source preview has not been requested.");
        }
    }

    fn sync_tree(&mut self) {
        let complete = self.model.discovery_complete() && !self.model.is_scanning();
        self.tree.sync(
            self.model.project_epoch(),
            self.model.catalog_epoch(),
            &self.model.rows,
            self.model.selected_keys(),
            self.model.selection_revision(),
            complete,
        );
    }

    fn tree_keyboard(&mut self, ctx: &egui::Context) {
        if self.manage_groups || self.manage_templates || self.model.closing {
            return;
        }
        let project_epoch = self.model.project_epoch();
        if ctx.memory(|memory| memory.focused()) != Some(tree_anchor_id(project_epoch)) {
            return;
        }
        self.tree.prepare_projection();
        let focused = self
            .tree
            .focused()
            .cloned()
            .or_else(|| self.tree.visible_rows().first().map(|row| row.key.clone()));
        let Some(focused) = focused else { return };
        if self.tree.projected_index(&focused).is_none() {
            let Some(first) = self.tree.visible_rows().first().map(|row| row.key.clone()) else {
                self.tree.set_focused(None);
                return;
            };
            self.tree.set_focused(Some(first));
        }
        let focused = self.tree.focused().cloned().unwrap_or(focused);
        self.tree.set_focused(Some(focused.clone()));
        let Some(index) = self.tree.projected_index(&focused) else {
            return;
        };

        let select_all =
            ctx.input(|input| input.modifiers.command && input.key_pressed(egui::Key::A));
        if select_all {
            ctx.input_mut(|input| {
                input.consume_key(egui::Modifiers::COMMAND, egui::Key::A);
            });
            if self.model.select_all_eligible() {
                self.set_context_feedback(format!(
                    "Selected all {} eligible files in the complete catalog.",
                    self.model.selection_count()
                ));
                self.sync_tree();
            } else {
                self.set_context_feedback(
                    "Wait for complete discovery before selecting all eligible files.",
                );
            }
            return;
        }

        let pressed = ctx.input(|input| {
            if input.modifiers != egui::Modifiers::NONE {
                return None;
            }
            [
                egui::Key::ArrowUp,
                egui::Key::ArrowDown,
                egui::Key::ArrowLeft,
                egui::Key::ArrowRight,
                egui::Key::Space,
            ]
            .into_iter()
            .find(|key| input.key_pressed(*key))
        });
        let Some(pressed) = pressed else {
            return;
        };
        ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, pressed);
        });

        self.tree.prepare_projection();
        let (current, adjacent) = {
            let rows = self.tree.visible_rows();
            let current = rows[index].clone();
            let adjacent = match pressed {
                egui::Key::ArrowUp => index
                    .checked_sub(1)
                    .and_then(|previous| rows.get(previous))
                    .map(|row| row.key.clone()),
                egui::Key::ArrowDown => rows.get(index + 1).map(|row| row.key.clone()),
                egui::Key::ArrowLeft if !current.directory || !current.expanded => rows
                    .iter()
                    .take(index)
                    .rev()
                    .find(|row| row.depth + 1 == current.depth)
                    .map(|row| row.key.clone()),
                egui::Key::ArrowRight if current.directory && current.expanded => rows
                    .get(index + 1)
                    .filter(|row| row.depth > current.depth)
                    .map(|row| row.key.clone()),
                _ => None,
            };
            (current, adjacent)
        };

        match pressed {
            egui::Key::ArrowLeft if current.directory && current.expanded => {
                self.tree.toggle_expanded(&current.key);
            }
            egui::Key::ArrowRight if current.directory && !current.expanded => {
                self.tree.toggle_expanded(&current.key);
            }
            egui::Key::ArrowLeft
            | egui::Key::ArrowUp
            | egui::Key::ArrowDown
            | egui::Key::ArrowRight => {
                if let Some(key) = adjacent {
                    self.tree.set_focused(Some(key.clone()));
                    self.tree.request_scroll_to(key.clone());
                }
            }
            egui::Key::Space if current.directory => {
                let counts = self.tree.counts_for(&current.key);
                let can_select_future = !self.tree.is_complete();
                let folder_rule = self.model.folder_rule(&current.key);
                if self.model.selectable_folder(&current.key)
                    && (counts.eligible_files > 0 || can_select_future || folder_rule.is_some())
                {
                    self.model
                        .choose_folder(current.key, folder_selection_target(counts, folder_rule));
                    self.sync_tree();
                }
            }
            egui::Key::Space if self.model.selectable_file(&current.key) => {
                self.model
                    .choose(current.key.clone(), !self.model.selected(&current.key));
                self.sync_tree();
            }
            _ => {}
        }
    }

    fn reconcile_tree_focus(
        &mut self,
        ctx: &egui::Context,
        rendered_widgets: Vec<TreeWidgetFocus>,
    ) {
        let project_epoch = self.model.project_epoch();
        let actual_focus = ctx.memory(|memory| memory.focused());
        let tab_pressed = ctx.input(|input| input.key_pressed(egui::Key::Tab));
        if actual_focus == Some(tree_anchor_id(project_epoch)) {
            self.tree.prepare_projection();
            let visible = self.tree.visible_rows();
            if !self
                .tree
                .focused()
                .is_some_and(|focused| self.tree.projected_index(focused).is_some())
            {
                self.tree
                    .set_focused(visible.first().map(|row| row.key.clone()));
            }
        } else if let Some(widget) = rendered_widgets
            .iter()
            .chain(self.tree_widgets.iter())
            .find(|widget| actual_focus == Some(widget.id) && widget.project_epoch == project_epoch)
        {
            self.tree.set_focused(Some(widget.key.clone()));
            ctx.memory_mut(|memory| memory.request_focus(tree_anchor_id(project_epoch)));
        } else if self.preview.selected_key.as_ref().is_some_and(|key| {
            actual_focus
                == Some(preview_text_id(
                    project_epoch,
                    self.model.catalog_epoch(),
                    key,
                ))
                || actual_focus
                    == Some(preview_line_input_id(
                        project_epoch,
                        self.model.catalog_epoch(),
                        key,
                    ))
        }) {
            // Keep the stable preview target while source text or its original
            // line field owns actual egui focus. Tree keyboard actions remain
            // gated on the separate tree anchor above.
        } else if actual_focus.is_some() || tab_pressed {
            self.tree.set_focused(None);
            self.tree.clear_scroll_target();
        }

        self.tree_widgets = rendered_widgets;
    }

    fn managers(&mut self, ctx: &egui::Context) {
        let mut group_changed = false;
        egui::Window::new("File Type Manager")
            .open(&mut self.manage_groups)
            .vscroll(true)
            .show(ctx, |ui| {
                let mut remove = None;
                for editor in &mut self.groups {
                    egui::CollapsingHeader::new(&editor.group.name)
                        .id_salt(editor.id.0)
                        .show(ui, |ui| {
                            ui.text_edit_singleline(&mut editor.group.name);
                            if ui.button("Delete group").clicked() {
                                remove = Some(editor.id);
                            }
                            ui.label("Extensions (comma separated)");
                            // Keep the editing buffer even when a trailing comma has
                            // not yet been followed by the next extension.
                            if ui
                                .text_edit_singleline(&mut editor.extension_text)
                                .changed()
                            {
                                editor.apply_extension_text();
                                group_changed |= self.group == Some(editor.id);
                            }
                        });
                }
                if let Some(id) = remove {
                    group_changed |= remove_group(&mut self.groups, &mut self.group, id);
                }
                if ui.button("Add group").clicked() {
                    let id = GroupId(self.next_group_id);
                    self.next_group_id = self.next_group_id.saturating_add(1);
                    self.groups.push(GroupEditor::empty(id));
                }
                if self.group_can_save && ui.button("Save changes").clicked() {
                    let groups: Vec<_> = self
                        .groups
                        .iter()
                        .map(|editor| editor.group.clone())
                        .collect();
                    self.group_save_status = Some(match save_filetypes(&groups) {
                        Ok(()) => "File type groups saved.".into(),
                        Err(error) => format!("Could not save filetypes.json: {error}"),
                    });
                } else if !self.group_can_save {
                    ui.add_enabled(false, egui::Button::new("Save changes"));
                }
                if let Some(status) = &self.group_save_status {
                    if status.starts_with("Could not") {
                        ui.colored_label(ui.visuals().error_fg_color, status);
                    } else {
                        ui.label(status);
                    }
                }
            });
        if group_changed {
            self.update_group();
        }
        self.template_manager(ctx);
    }

    fn template_manager(&mut self, ctx: &egui::Context) {
        if !self.manage_templates {
            return;
        }
        let preview_templates = self.template_definitions();
        let preview_variables = self.current_template_variables();
        egui::Window::new("AI Template Manager")
            .open(&mut self.manage_templates)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.label(
                    "Legacy presets remain in working-directory presets.json and are still resolved by the CLI. Rich templates are stored separately in the per-user versioned settings directory.",
                );
                if let Some(path) = crate::preferences::rich_templates_location() {
                    ui.label(format!("Rich template store: {}", path.display()));
                }
                ui.label("Search names and text; duplicate names remain distinct by stable identity.");
                ui.text_edit_singleline(&mut self.template_search);
                ui.separator();
                if !self.legacy_presets_can_edit {
                    if let Some(reason) = &self.legacy_presets_save_status {
                        let color = if reason.starts_with("Could not") {
                            ui.visuals().error_fg_color
                        } else {
                            ui.visuals().warn_fg_color
                        };
                        ui.colored_label(color, reason);
                    }
                }

                ui.collapsing("Legacy presets (CLI-visible)", |ui| {
                    let query = self.template_search.clone();
                    let mut shown = false;
                    let mut remove = None;
                    let mut duplicate = None;
                    let mut preview = None;
                    for entry in self.legacy_templates.entries_mut() {
                        let definition = TemplateDefinition {
                            id: TemplateId::Legacy(entry.id),
                            name: entry.command.name.clone(),
                            text: entry.command.text.clone(),
                            kind: TemplateKind::Legacy,
                        };
                        if !template_matches_search(&definition, &query) {
                            continue;
                        }
                        shown = true;
                        egui::CollapsingHeader::new(format!(
                            "{} · legacy #{}",
                            entry.command.name, entry.id
                        ))
                        .id_salt(("legacy-template", entry.id))
                        .show(ui, |ui| {
                            ui.add_enabled_ui(self.legacy_presets_can_edit, |ui| {
                                ui.label("This entry remains a literal CLI preset unless expansion is explicitly enabled in the composition list.");
                                ui.label("Name");
                                ui.text_edit_singleline(&mut entry.command.name);
                                ui.label("Text");
                                ui.text_edit_multiline(&mut entry.command.text);
                            });
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("Preview").clicked() {
                                    preview = Some(TemplateId::Legacy(entry.id));
                                }
                                if ui
                                    .add_enabled(
                                        self.legacy_presets_can_edit,
                                        egui::Button::new("Duplicate"),
                                    )
                                    .clicked()
                                {
                                    duplicate = Some(entry.id);
                                }
                                if ui
                                    .add_enabled(
                                        self.legacy_presets_can_edit,
                                        egui::Button::new("Delete"),
                                    )
                                    .clicked()
                                {
                                    remove = Some(entry.id);
                                }
                            });
                        });
                    }
                    if !shown {
                        ui.label("No legacy presets match this search.");
                    }
                    if ui
                        .add_enabled(
                            self.legacy_presets_can_edit,
                            egui::Button::new("Add legacy preset"),
                        )
                        .clicked()
                    {
                        match self.legacy_templates.add() {
                            Ok(id) => self.template_action_status =
                                Some(format!("Added {id:?}; it is not selected automatically.")),
                            Err(error) => {
                                self.template_action_status =
                                    Some(format!("Could not add a legacy preset: {error}"))
                            }
                        }
                    }
                    if let Some(id) = duplicate {
                        match self.legacy_templates.duplicate(id) {
                            Ok(Some(new_id)) => {
                                self.template_action_status = Some(format!(
                                    "Duplicated {new_id:?}; it remains unselected until explicitly added."
                                ));
                            }
                            Ok(None) => {
                                self.template_action_status =
                                    Some("Could not find the legacy preset to duplicate.".into());
                            }
                            Err(error) => {
                                self.template_action_status =
                                    Some(format!("Could not duplicate the legacy preset: {error}"));
                            }
                        }
                    }
                    if let Some(id) = remove {
                        self.legacy_templates.remove(id);
                        let removed = TemplateId::Legacy(id);
                        remove_selection(&mut self.selected_templates, &removed);
                        if self.template_preview.as_ref() == Some(&removed) {
                            self.template_preview = None;
                        }
                        self.add_template_choice = self
                            .add_template_choice
                            .take()
                            .filter(|choice| choice != &removed);
                    }
                    if let Some(id) = preview {
                        self.template_preview = Some(id);
                    }
                    if self.legacy_presets_can_save
                        && ui.button("Save legacy presets.json").clicked()
                    {
                        self.legacy_presets_save_status =
                            Some(match save_presets(&self.legacy_templates.to_presets()) {
                                Ok(()) => "Legacy presets saved.".into(),
                                Err(error) => format!("Could not save presets.json: {error}"),
                            });
                    } else if !self.legacy_presets_can_save {
                        ui.add_enabled(
                            false,
                            egui::Button::new("Save legacy presets.json (read-only; see reason above)"),
                        );
                    }
                    if self.legacy_presets_can_edit {
                        if let Some(status) = &self.legacy_presets_save_status {
                            if status.starts_with("Could not") {
                                ui.colored_label(ui.visuals().error_fg_color, status);
                            } else {
                                ui.label(status);
                            }
                        }
                    }
                });

                ui.collapsing("Rich templates (not CLI presets)", |ui| {
                    let query = self.template_search.clone();
                    let mut shown = false;
                    let mut remove = None;
                    let mut duplicate = None;
                    let mut preview = None;
                    for template in self.rich_templates.templates_mut() {
                        let definition = TemplateDefinition {
                            id: TemplateId::Rich(template.id.clone()),
                            name: template.name.clone(),
                            text: template.text.clone(),
                            kind: TemplateKind::Rich,
                        };
                        if !template_matches_search(&definition, &query) {
                            continue;
                        }
                        shown = true;
                        let id = template.id.clone();
                        egui::CollapsingHeader::new(format!("{} · {}", template.name, id))
                            .id_salt(("rich-template", id.clone()))
                            .show(ui, |ui| {
                                ui.label("Name");
                                ui.text_edit_singleline(&mut template.name);
                                ui.label("Text (plain placeholders only)");
                                ui.text_edit_multiline(&mut template.text);
                                ui.horizontal_wrapped(|ui| {
                                    if ui.button("Preview expanded text").clicked() {
                                        preview = Some(TemplateId::Rich(id.clone()));
                                    }
                                    if ui.button("Duplicate").clicked() {
                                        duplicate = Some(id.clone());
                                    }
                                    if ui.button("Delete").clicked() {
                                        remove = Some(id.clone());
                                    }
                                });
                            });
                    }
                    if !shown {
                        ui.label("No rich templates match this search.");
                    }
                    if ui.button("Add rich template").clicked() {
                        match self.rich_templates.add() {
                            Ok(id) => self.template_action_status =
                                Some(format!("Added {id:?}; it is not selected automatically.")),
                            Err(error) => {
                                self.template_action_status =
                                    Some(format!("Could not add a rich template: {error}"))
                            }
                        }
                    }
                    if let Some(id) = duplicate {
                        match self.rich_templates.duplicate(&id) {
                            Ok(Some(new_id)) => {
                                self.template_action_status = Some(format!(
                                    "Duplicated {new_id:?}; it remains unselected until explicitly added."
                                ));
                            }
                            Ok(None) => {
                                self.template_action_status =
                                    Some("Could not find the rich template to duplicate.".into());
                            }
                            Err(error) => {
                                self.template_action_status =
                                    Some(format!("Could not duplicate the rich template: {error}"));
                            }
                        }
                    }
                    if let Some(id) = remove {
                        self.rich_templates.remove(&id);
                        let removed = TemplateId::Rich(id);
                        remove_selection(&mut self.selected_templates, &removed);
                        if self.template_preview.as_ref() == Some(&removed) {
                            self.template_preview = None;
                        }
                        self.add_template_choice = self
                            .add_template_choice
                            .take()
                            .filter(|choice| choice != &removed);
                    }
                    if let Some(id) = preview {
                        self.template_preview = Some(id);
                    }
                    if self.rich_templates_can_save
                        && ui.button("Save rich templates").clicked()
                    {
                        self.rich_templates_save_status =
                            Some(match save_rich_templates(&self.rich_templates) {
                                Ok(()) => "Rich templates saved.".into(),
                                Err(error) => format!("Could not save rich templates: {error}"),
                            });
                    } else if !self.rich_templates_can_save {
                        ui.add_enabled(
                            false,
                            egui::Button::new("Save rich templates (repair store first)"),
                        );
                    }
                    if let Some(status) = &self.rich_templates_save_status {
                        if status.starts_with("Could not") {
                            ui.colored_label(ui.visuals().error_fg_color, status);
                        } else {
                            ui.label(status);
                        }
                    }
                });

                if let Some(status) = &self.template_action_status {
                    if status.starts_with("Could not") {
                        ui.colored_label(ui.visuals().error_fg_color, status);
                    } else {
                        ui.label(status);
                    }
                }
                if let Some(id) = self.template_preview.clone() {
                    if let Some(template) = preview_templates
                        .iter()
                        .find(|template| template.id == id)
                    {
                        let expand = template.kind == TemplateKind::Rich
                            || self
                                .selected_templates
                                .iter()
                                .find(|selected| selected.id == template.id)
                                .is_some_and(|selected| selected.expand_legacy);
                        let preview = if expand {
                            expand_template(&template.text, &preview_variables)
                        } else {
                            ComposedInstructions {
                                text: template.text.clone(),
                                issues: Vec::new(),
                            }
                        };
                        ui.separator();
                        ui.heading(format!("Preview: {}", template_label(template)));
                        if template.kind == TemplateKind::Legacy
                            && !self.selected_templates.iter().any(|selection| {
                                selection.id == template.id && selection.expand_legacy
                            })
                        {
                            ui.label(
                                "Shown literally. To expand legacy variables, add this preset to the composition and explicitly enable expansion.",
                            );
                        }
                        for issue in &preview.issues {
                            ui.colored_label(ui.visuals().error_fg_color, issue.to_string());
                        }
                        egui::ScrollArea::vertical()
                            .max_height(220.0)
                            .show(ui, |ui| {
                                ui.label(&preview.text);
                            });
                    } else {
                        ui.label("The previewed template was deleted.");
                    }
                }
            });
    }
}

enum TreeAction {
    Detail {
        key: RelativeKey,
        directory: bool,
        mode: Option<Detail>,
    },
    Focus(RelativeKey),
    ToggleExpansion(RelativeKey),
    FileSelection {
        key: RelativeKey,
        include: bool,
    },
    FolderSelection {
        key: RelativeKey,
        include: bool,
    },
    IncludeOnly(RelativeKey),
    Preview(RelativeKey),
    OpenEditor(RelativeKey),
    OpenFolder {
        key: RelativeKey,
        is_directory: bool,
    },
    CopyPath {
        key: RelativeKey,
        absolute: bool,
    },
    SearchScope(RelativeKey),
}

fn remove_group(
    groups: &mut Vec<GroupEditor>,
    selected: &mut Option<GroupId>,
    removed: GroupId,
) -> bool {
    let Some(index) = groups.iter().position(|group| group.id == removed) else {
        return false;
    };
    groups.remove(index);
    if *selected == Some(removed) {
        *selected = None;
        true
    } else {
        false
    }
}

fn template_label(template: &TemplateDefinition) -> String {
    match &template.id {
        TemplateId::Legacy(id) => format!("Legacy preset #{id}: {}", template.name),
        TemplateId::Rich(id) => format!("Rich template [{id}]: {}", template.name),
    }
}

fn tree_row_scope_id(project_epoch: u64, key: &RelativeKey) -> egui::Id {
    egui::Id::new(("context-file-tree-row", project_epoch, key.as_path()))
}

fn tree_row_click_id(project_epoch: u64, key: &RelativeKey) -> egui::Id {
    tree_row_scope_id(project_epoch, key).with("label-click")
}

fn tree_anchor_id(project_epoch: u64) -> egui::Id {
    egui::Id::new(("context-file-tree-anchor", project_epoch))
}

fn tree_control_id(project_epoch: u64, key: &RelativeKey, control: &'static str) -> egui::Id {
    tree_row_scope_id(project_epoch, key).with(control)
}

fn preview_text_id(project_epoch: u64, catalog_epoch: u64, key: &RelativeKey) -> egui::Id {
    egui::Id::new((
        "context-source-preview-text",
        project_epoch,
        catalog_epoch,
        key.as_path(),
    ))
}

fn preview_line_input_id(project_epoch: u64, catalog_epoch: u64, key: &RelativeKey) -> egui::Id {
    egui::Id::new((
        "context-source-preview-line",
        project_epoch,
        catalog_epoch,
        key.as_path(),
    ))
}

fn tree_click_sense() -> egui::Sense {
    egui::Sense {
        click: true,
        drag: false,
        focusable: false,
    }
}

fn tree_expander(ui: &mut egui::Ui, id: egui::Id, symbol: &str) -> egui::Response {
    let (_, rect) = ui.allocate_space(egui::vec2(18.0, ROW_HEIGHT));
    let response = ui.interact(rect, id, tree_click_sense());
    let visuals = ui.style().interact(&response);
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, visuals.rounding, visuals.bg_fill);
    }
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        symbol,
        egui::TextStyle::Button.resolve(ui.style()),
        visuals.text_color(),
    );
    if response.has_focus() {
        ui.painter()
            .rect_stroke(rect.shrink(1.0), 1.0, ui.visuals().selection.stroke);
    }
    response
}

fn tree_checkbox(
    ui: &mut egui::Ui,
    id: egui::Id,
    checked: &mut bool,
    indeterminate: bool,
    enabled: bool,
) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| {
        let (_, rect) = ui.allocate_space(egui::vec2(ui.spacing().icon_width, ROW_HEIGHT));
        let mut response = ui.interact(rect, id, tree_click_sense());
        if response.clicked() {
            *checked = !*checked;
            response.mark_changed();
        }

        let visuals = ui.style().interact(&response);
        let (small_icon_rect, big_icon_rect) = ui.spacing().icon_rectangles(rect);
        ui.painter().add(egui::epaint::RectShape::new(
            big_icon_rect.expand(visuals.expansion),
            visuals.rounding,
            visuals.bg_fill,
            visuals.bg_stroke,
        ));
        if indeterminate {
            ui.painter().add(egui::Shape::hline(
                small_icon_rect.x_range(),
                small_icon_rect.center().y,
                visuals.fg_stroke,
            ));
        } else if *checked {
            ui.painter().add(egui::Shape::line(
                vec![
                    egui::pos2(small_icon_rect.left(), small_icon_rect.center().y),
                    egui::pos2(small_icon_rect.center().x, small_icon_rect.bottom()),
                    egui::pos2(small_icon_rect.right(), small_icon_rect.top()),
                ],
                visuals.fg_stroke,
            ));
        }
        response
    })
    .inner
}

fn track_tree_widget(
    response: &egui::Response,
    key: &RelativeKey,
    project_epoch: u64,
    widgets: &mut Vec<TreeWidgetFocus>,
) {
    widgets.push(TreeWidgetFocus {
        id: response.id,
        key: key.clone(),
        project_epoch,
        #[cfg(test)]
        rect: response.rect,
    });
}

fn folder_selection_target(counts: SelectionCounts, rule: Option<bool>) -> bool {
    if counts.eligible_files == 0 {
        rule != Some(true)
    } else {
        counts.tri_state() != TriState::All
    }
}

fn file_type(entry: &Entry) -> String {
    entry.key.as_path().extension().map_or_else(
        || "Extensionless".to_owned(),
        |extension| format!(".{}", extension.to_string_lossy()),
    )
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

const COMPACT_LAYOUT_WIDTH: f32 = 1180.0;

fn compact_layout(width: f32) -> bool {
    !width.is_finite() || width < COMPACT_LAYOUT_WIDTH
}

fn entry_state_label(state: EntryState) -> &'static str {
    match state {
        EntryState::Admitted => "Eligible",
        EntryState::Excluded => "Excluded",
        EntryState::Pruned => "Pruned",
        EntryState::Unreadable => "Unreadable",
    }
}

fn reason_label(reason: &Reason) -> String {
    match reason {
        Reason::Safety(reason) => format!("Safety exclusion: {reason}"),
        Reason::Artifact => "Known generated output".into(),
        Reason::Protected => "Protected file; not selectable".into(),
        Reason::Exact => "Explicit catalog choice".into(),
        Reason::UserPattern { pattern, included } => format!(
            "User pattern {pattern:?} {} this entry",
            if *included { "includes" } else { "excludes" }
        ),
        Reason::GitRule {
            file,
            pattern,
            included,
        } => format!(
            "Project rule {} ({pattern:?}) {} this entry",
            file.display(),
            if *included { "includes" } else { "excludes" }
        ),
        Reason::Smart(reason) => format!("Smart exclusion: {reason}"),
        Reason::Ordinary => "No exclusion rule".into(),
        Reason::Unreadable => "Entry could not be read".into(),
        Reason::NonRecursive => "Outside root-only scan scope".into(),
    }
}

fn selection_source_label(source: Option<SelectionSource>) -> String {
    match source {
        Some(SelectionSource::ManualFile { include: true }) => "Manual include".into(),
        Some(SelectionSource::ManualFile { include: false }) => "Manual exclude".into(),
        Some(SelectionSource::FolderRule { folder, include }) => format!(
            "Folder rule {} from {}",
            if include { "includes" } else { "excludes" },
            folder.as_path().display()
        ),
        Some(SelectionSource::Automatic { recommended: true }) => "Auto recommendation".into(),
        Some(SelectionSource::Automatic { recommended: false }) => "Not recommended by Auto".into(),
        Some(SelectionSource::Group { recommended: true }) => "Selected file-type group".into(),
        Some(SelectionSource::Group { recommended: false }) => {
            "Outside selected file-type group".into()
        }
        Some(SelectionSource::ExplicitOnly) => "Explicit selection only".into(),
        None => "Not selectable".into(),
    }
}

fn context_folder_path(root: &Path, key: &RelativeKey, is_directory: bool) -> PathBuf {
    let mut path = root.join(key.as_path());
    if !is_directory {
        path.pop();
    }
    path
}

fn dispatch_context_folder(
    root: &ResolvedRoot,
    key: &RelativeKey,
    is_directory: bool,
    cancel: &Cancellation,
    launch: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    cancel.check()?;
    let root_guard = DirectoryChain::capture(&root.path)?;
    if root_guard.leaf() != root.identity {
        return Err(io::Error::other(
            "project directory changed; reload before opening this path",
        ));
    }
    if !is_directory {
        drop(root_guard.open_source(&root.path, key)?);
    }

    // A RelativeKey has only normal components; even taking its containing
    // folder for a root-level file cannot escape the root.
    let path = context_folder_path(&root.path, key, is_directory);
    let folder_guard = DirectoryChain::capture(&path)?;
    root_guard.check()?;
    folder_guard.check()?;
    cancel.check()?;
    // The OS/file manager resolves the pathname again after these checks.
    launch(&path)
}

fn dispatch_editor(
    root: &ResolvedRoot,
    entry: &Entry,
    executable: &Path,
    cancel: &Cancellation,
) -> io::Result<()> {
    cancel.check()?;
    if entry.kind != EntryKind::File || entry.state != EntryState::Admitted {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "editor launch requires a currently eligible source file",
        ));
    }
    let root_guard = DirectoryChain::capture(&root.path)?;
    if root_guard.leaf() != root.identity {
        return Err(io::Error::other(
            "project directory changed; reload before opening this source",
        ));
    }
    let source = root_guard.open_source(&root.path, &entry.key)?;
    let stamp = inspect(&source)?;
    let metadata = source.metadata()?;
    if entry
        .identity
        .is_some_and(|identity| identity != stamp.identity)
        || entry.bytes.is_some_and(|size| size != metadata.len())
        || entry
            .modified
            .is_some_and(|modified| metadata.modified().ok() != Some(modified))
    {
        return Err(io::Error::other(
            "source changed since discovery; refresh before opening it",
        ));
    }
    root_guard.check()?;
    let source_path = root.path.join(entry.key.as_path());
    drop(source);
    cancel.check()?;
    crate::utils::launch_trusted_editor(executable, &source_path)
}

fn preview_layouter(
    ui: &egui::Ui,
    text: &str,
    highlights: &[crate::preview_job::HighlightSpan],
    wrap_width: f32,
) -> Arc<egui::Galley> {
    let plain = ui.visuals().text_color();
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = wrap_width;
    let format = |color| egui::TextFormat {
        font_id: egui::FontId::monospace(13.0),
        color,
        ..Default::default()
    };
    let mut offset = 0;
    for span in highlights {
        if span.range.start < offset || span.range.end > text.len() {
            continue;
        }
        if span.range.start > offset {
            job.append(&text[offset..span.range.start], 0.0, format(plain));
        }
        let color = match span.kind {
            HighlightKind::Keyword => ui.visuals().hyperlink_color,
            HighlightKind::String => ui.visuals().warn_fg_color,
            HighlightKind::Comment => ui.visuals().weak_text_color(),
            HighlightKind::Number => ui.visuals().error_fg_color,
        };
        job.append(&text[span.range.clone()], 0.0, format(color));
        offset = span.range.end;
    }
    if offset < text.len() {
        job.append(&text[offset..], 0.0, format(plain));
    }
    ui.fonts(|fonts| fonts.layout_job(job))
}

fn preview_selection_range(
    text: &str,
    state: &egui::widgets::text_edit::TextEditState,
) -> Option<std::ops::Range<usize>> {
    let range = state.cursor.char_range()?;
    let start = range.primary.index.min(range.secondary.index);
    let end = range.primary.index.max(range.secondary.index);
    if start == end {
        return None;
    }
    Some(char_index_to_byte(text, start)..char_index_to_byte(text, end))
}

fn char_index_to_byte(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map_or(text.len(), |(byte, _)| byte)
}

fn original_line_offset(text: &str, line: usize) -> Option<usize> {
    if line == 0 {
        return None;
    }
    if line == 1 {
        return Some(0);
    }
    text.match_indices('\n')
        .nth(line - 2)
        .map(|(offset, _)| offset + 1)
}

fn tree_row_text(
    row: &VisibleRow,
    entry: Option<&Entry>,
    counts: SelectionCounts,
    selected: bool,
    source: Option<SelectionSource>,
    folder_rule: Option<bool>,
    complete: bool,
) -> String {
    let name = row
        .key
        .as_path()
        .file_name()
        .unwrap_or(row.key.as_path().as_os_str())
        .to_string_lossy();
    if row.directory {
        let exclusion = entry
            .filter(|entry| entry.state != EntryState::Admitted)
            .map_or_else(String::new, |entry| {
                format!(" · {}", reason_label(&entry.reason))
            });
        return format!(
            "Folder {name} · {}/{} eligible · {} selected · {} known{}{}{}",
            counts.selected_files,
            counts.eligible_files,
            format_bytes(counts.selected_bytes),
            format_bytes(counts.known_bytes),
            if complete { "" } else { " · incomplete" },
            folder_rule.map_or_else(String::new, |include| {
                format!(
                    " · folder {} rule",
                    if include { "include" } else { "exclude" }
                )
            }),
            exclusion
        );
    }
    let Some(entry) = entry else {
        return name.into_owned();
    };
    if entry.kind == EntryKind::File {
        if entry.state == EntryState::Admitted {
            return format!(
                "{name} · {} · {} · {} · {}",
                file_type(entry),
                entry
                    .bytes
                    .map_or_else(|| "size unknown".into(), format_bytes),
                if selected { "Included" } else { "Not included" },
                selection_source_label(source)
            );
        }
        return format!(
            "{name} · {} · {} · {} · {}",
            file_type(entry),
            entry
                .bytes
                .map_or_else(|| "size unknown".into(), format_bytes),
            entry_state_label(entry.state),
            reason_label(&entry.reason)
        );
    }
    format!(
        "{name} · {} · {} · {}",
        if entry.kind == EntryKind::Directory {
            "Folder"
        } else {
            "Other object"
        },
        entry_state_label(entry.state),
        reason_label(&entry.reason)
    )
}

fn tree_row_tooltip(
    row: &VisibleRow,
    entry: Option<&Entry>,
    counts: SelectionCounts,
    selected: bool,
    source: Option<SelectionSource>,
    folder_rule: Option<bool>,
    complete: bool,
) -> String {
    let mut lines = vec![row.key.as_path().display().to_string()];
    if row.directory {
        lines.push("Type: Folder".into());
        lines.push(format!(
            "Known descendants: {} eligible files; {} selected; {} known bytes",
            counts.eligible_files, counts.selected_files, counts.known_bytes
        ));
        lines.push(format!(
            "Selected known size: {}",
            format_bytes(counts.selected_bytes)
        ));
        if let Some(include) = folder_rule {
            lines.push(format!(
                "Folder rule: {}",
                if include {
                    "include eligible descendants"
                } else {
                    "exclude eligible descendants"
                }
            ));
        }
        if !complete {
            lines.push(
                "Counts are incomplete; a folder action also applies to eligible files discovered later."
                    .into(),
            );
        }
    }
    if let Some(entry) = entry {
        if entry.kind == EntryKind::File {
            lines.push(format!("File type: {}", file_type(entry)));
            lines.push(format!(
                "Known size: {}",
                entry.bytes.map_or_else(|| "unknown".into(), format_bytes)
            ));
            if !selected {
                lines.push("Not included".into());
            }
            lines.push(format!("Selection: {}", selection_source_label(source)));
            if !entry.detection.recommendations.is_empty() {
                lines.push(format!(
                    "Recommendations: {}",
                    entry
                        .detection
                        .recommendations
                        .iter()
                        .map(|reason| reason.description())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if let Some(status) = entry.detection.manifest_status {
                lines.push(status.description().into());
            }
        }
        lines.push(format!("Catalog state: {}", entry_state_label(entry.state)));
        lines.push(format!("Reason: {}", reason_label(&entry.reason)));
    }
    lines.join("\n")
}

fn detection_summary(report: &DetectionReport) -> String {
    let languages: Vec<_> = report
        .languages
        .iter()
        .map(|language| language.label())
        .collect();
    match languages.as_slice() {
        [] => {
            let mut observed: Vec<_> = report
                .extensions
                .iter()
                .take(8)
                .map(|(extension, count)| format!(".{} ({count})", extension.to_string_lossy()))
                .collect();
            let omitted_names = report.extensions.len().saturating_sub(8);
            let omitted = omitted_names.saturating_add(report.other_extensions);
            if omitted > 0 {
                observed.push(format!("{omitted} other/unnamed extension(s)"));
            }
            if observed.is_empty() {
                "Auto — Unknown (no observed extensions)".into()
            } else {
                format!("Auto — Unknown (observed {})", observed.join(", "))
            }
        }
        [language] => format!("Auto — {language}"),
        _ => format!("Mixed — {}", languages.join(" + ")),
    }
}

fn show_result_action_status(ui: &mut egui::Ui, status: &ResultActionStatus) {
    let target = status
        .path
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "no successful artifact".into());
    match &status.state {
        ResultActionState::Running => {
            ui.spinner();
            ui.label(format!("{}: working on {target}…", status.action.label()));
        }
        ResultActionState::Succeeded(message) => {
            ui.label(format!(
                "{}: {message} Target: {target}",
                status.action.label()
            ));
        }
        ResultActionState::Failed(error) => {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("{} failed for {target}: {error}", status.action.label()),
            );
        }
        ResultActionState::Cancelled => {
            ui.label(format!("{} cancelled for {target}.", status.action.label()));
        }
    }
}

fn show_skip_diagnostics(
    ui: &mut egui::Ui,
    skips: &std::collections::BTreeMap<RelativeKey, &'static str>,
    page: &mut usize,
) {
    const PAGE_SIZE: usize = 20;
    let page_count = skips.len().saturating_add(PAGE_SIZE - 1) / PAGE_SIZE;
    *page = (*page).min(page_count.saturating_sub(1));
    ui.collapsing(format!("Skipped input details ({})", skips.len()), |ui| {
        ui.horizontal(|ui| {
            if ui
                .add_enabled(*page > 0, egui::Button::new("Previous"))
                .clicked()
            {
                *page -= 1;
            }
            ui.label(format!("Page {} of {page_count}", *page + 1));
            if ui
                .add_enabled(*page + 1 < page_count, egui::Button::new("Next"))
                .clicked()
            {
                *page += 1;
            }
        });
        let start = *page * PAGE_SIZE;
        egui::ScrollArea::vertical()
            .max_height(120.0)
            .show(ui, |ui| {
                for (key, reason) in skips.iter().skip(start).take(PAGE_SIZE) {
                    ui.label(format!("{:?} — {reason}", key.as_path()));
                }
            });
    });
}

impl eframe::App for ContextApp {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) {
            self.model.close();
            self.preview.clear();
            self.search.cancel();
            if self.model.export.is_some() || self.model.result_action.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
        }
        if let Some(root) = self.model.poll(&self.output()) {
            if self.submitted_text.take().as_ref() == Some(&self.path) {
                self.path = root.display().to_string();
            }
        }
        self.poll_context_launch();
        self.sync_tree();
        self.sync_instruction_composition();
        self.search.poll(&self.model, ctx);
        self.sync_preview_target(ctx);
        if self.model.closing && self.model.export.is_none() && self.model.result_action.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if let Some(size) = ctx.input(|i| i.viewport().inner_rect.map(|r| r.size())) {
            self.model.prefs.remember_window_size([size.x, size.y]);
        }
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            if self.manage_groups || self.manage_templates {
                self.manage_groups = false;
                self.manage_templates = false;
                ctx.input_mut(|input| {
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
                });
            } else if self.search.escape(ctx)
                || (!ctx.wants_keyboard_input() && self.search.escape_unfocused())
            {
                ctx.input_mut(|input| {
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
                });
            }
        }
        let modal_open = self.manage_groups || self.manage_templates;
        let shortcuts = !modal_open && !self.model.closing && !ctx.wants_keyboard_input();
        if shortcuts && self.model.export.is_none() && self.model.result_action.is_none() {
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::O)) {
                self.browse();
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::L)) {
                ctx.memory_mut(|m| m.request_focus(egui::Id::new("project-path")));
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
                self.focus_search(ctx, ctx.input(|i| i.modifiers.shift));
            }
            if ctx.input(|i| i.key_pressed(egui::Key::F5)) {
                self.model.refresh(&self.output());
            }
        }
        let drops = ctx.input(|i| i.raw.dropped_files.clone());
        if !drops.is_empty() {
            if drops.iter().any(|file| file.path.is_none()) {
                self.model.input_error =
                    Some("Drop rejected: native file paths are required.".into());
            } else {
                self.submitted_text = Some(self.path.clone());
                self.model
                    .drop_paths(drops.into_iter().filter_map(|f| f.path).collect());
            }
        }
        egui::TopBottomPanel::top("project").show(ctx, |ui| self.toolbar(ui));
        let search_changed = egui::TopBottomPanel::top("repository-search")
            .resizable(true)
            .height_range(72.0..=280.0)
            .default_height(116.0)
            .show(ctx, |ui| self.search.show_bar(ui, &self.model, ctx))
            .inner;
        if search_changed {
            self.compact_tab = CompactTab::Search;
            self.center_tab = CenterTab::Search;
        }
        let output_height = self.model.prefs.output_height;
        let output_panel = egui::TopBottomPanel::bottom("output")
            .resizable(true)
            .height_range(120.0..=360.0)
            .default_height(output_height)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.output_panel(ui, shortcuts);
                    if let Some(error) = &self.settings_error {
                        ui.label(error);
                    }
                });
            });
        self.model
            .prefs
            .remember_output_height(output_panel.response.rect.height());
        let mut preview_request: Option<SearchPreview> = None;
        if compact_layout(ctx.screen_rect().width()) {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut self.compact_tab, CompactTab::Files, "Files");
                    ui.selectable_value(
                        &mut self.compact_tab,
                        CompactTab::Search,
                        "Search results",
                    );
                    ui.selectable_value(&mut self.compact_tab, CompactTab::Preview, "Preview");
                    ui.selectable_value(&mut self.compact_tab, CompactTab::Package, "Package");
                    ui.selectable_value(
                        &mut self.compact_tab,
                        CompactTab::Duplicates,
                        "Duplicates",
                    );
                    ui.selectable_value(&mut self.compact_tab, CompactTab::Settings, "Settings");
                });
                ui.separator();
                match self.compact_tab {
                    CompactTab::Files => self.files(ui),
                    CompactTab::Search => {
                        preview_request = self.search.results_ui(ui, &mut self.model);
                    }
                    CompactTab::Preview => self.preview(ui),
                    CompactTab::Package => self.package_view(ui, false),
                    CompactTab::Duplicates => self.package_view(ui, true),
                    CompactTab::Settings => {
                        egui::ScrollArea::vertical().show(ui, |ui| self.settings(ui));
                    }
                }
            });
        } else {
            let tree_panel = egui::SidePanel::left("files")
                .resizable(true)
                .width_range(250.0..=520.0)
                .default_width(self.model.prefs.tree_width)
                .show(ctx, |ui| self.files(ui));
            let settings_panel = egui::SidePanel::right("settings")
                .resizable(true)
                .width_range(220. ..=440.)
                .default_width(self.model.prefs.settings_width)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| self.settings(ui))
                });
            self.model.prefs.remember_panel_widths(
                tree_panel.response.rect.width(),
                settings_panel.response.rect.width(),
            );
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut self.center_tab, CenterTab::Search, "Search results");
                    ui.selectable_value(&mut self.center_tab, CenterTab::Preview, "Source preview");
                    ui.selectable_value(&mut self.center_tab, CenterTab::Package, "Package");
                    ui.selectable_value(&mut self.center_tab, CenterTab::Duplicates, "Duplicates");
                });
                ui.separator();
                match self.center_tab {
                    CenterTab::Search => {
                        preview_request = self.search.results_ui(ui, &mut self.model);
                    }
                    CenterTab::Preview => self.preview(ui),
                    CenterTab::Package => self.package_view(ui, false),
                    CenterTab::Duplicates => self.package_view(ui, true),
                }
            });
        }
        if let Some(request) = preview_request {
            self.open_preview_at(request.key, request.hit, ctx);
            self.sync_preview_target(ctx);
        }
        self.sync_tree();
        self.managers(ctx);
    }
}

impl Drop for ContextApp {
    fn drop(&mut self) {
        self.model.close();
        self.preview.clear();
        self.search.cancel();
        if let Some(job) = &self.context_launch {
            job.work.cancel.cancel();
        }
        if let Some(path) = &self.settings_path {
            if let Err(err) = self.model.prefs.save_session(path) {
                eprintln!("Could not save GUI settings to {}: {err}", path.display());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detection::LanguageKind;
    use std::{
        fs,
        sync::{mpsc, Arc},
        time::Duration,
    };

    fn relative(path: &str) -> RelativeKey {
        RelativeKey::new(std::path::Path::new(path)).unwrap()
    }

    fn headless_app(file_count: usize) -> (ContextApp, tempfile::TempDir, egui::Context) {
        let fixture = tempfile::tempdir().unwrap();
        let cwd = fixture.path().join("launch");
        let root = cwd.join("synthetic project");
        fs::create_dir_all(&root).unwrap();
        for index in 0..file_count {
            fs::write(
                root.join(format!("file-{index:04}.rs")),
                format!("fn synthetic_{index}() {{}}"),
            )
            .unwrap();
        }
        let output = cwd.join("out.txt");
        let (send, wake) = mpsc::channel();
        let egui_ctx = egui::Context::default();
        let search_ctx = egui_ctx.clone();
        let model = Controller::new(
            cwd,
            Preferences::default(),
            Arc::new(move || {
                let _ = send.send(());
            }),
        )
        .unwrap();
        let mut app = ContextApp {
            package_page: 0,
            duplicate_group: 0,
            skip_diagnostics_page: 0,
            model,
            tree: FileTree::default(),
            tree_widgets: Vec::new(),
            settings_path: None,
            settings_error: None,
            path: root.display().to_string(),
            submitted_text: None,
            destination: output.display().to_string(),
            legacy_templates: LegacyTemplateSet::default(),
            rich_templates: RichTemplateStore::default(),
            selected_templates: Vec::new(),
            template_variables: TemplateVariables::default(),
            composed_instructions: ComposedInstructions::default(),
            final_instructions: FinalInstructionState::default(),
            add_template_choice: None,
            template_search: String::new(),
            template_preview: None,
            template_action_status: None,
            groups: Vec::new(),
            next_group_id: 1,
            group: None,
            manage_templates: false,
            manage_groups: false,
            compact_tab: CompactTab::Files,
            center_tab: CenterTab::Preview,
            preview: PreviewState::default(),
            group_can_save: true,
            group_save_status: None,
            legacy_presets_can_edit: true,
            legacy_presets_can_save: true,
            legacy_presets_save_status: None,
            rich_templates_can_save: true,
            rich_templates_save_status: None,
            search: SearchPanel::new(Arc::new(move || search_ctx.request_repaint())),
            context_feedback: None,
            context_action_revision: 0,
            editor_executable: None,
            editor_status: None,
            context_launch: None,
        };
        app.model.load(root, &output);
        loop {
            app.model.poll(&output);
            if !app.model.is_scanning() {
                break;
            }
            wake.recv_timeout(Duration::from_secs(5))
                .expect("synthetic catalog worker did not signal");
        }
        app.sync_tree();
        (app, fixture, egui_ctx)
    }

    #[test]
    fn template_context_uses_selected_entries_without_changing_file_selection() {
        let (mut app, _fixture, _ctx) = headless_app(2);
        let before: Vec<_> = app.model.selected_keys().iter().cloned().collect();
        let rich_id = app.rich_templates.templates()[0].id.clone();
        assert!(add_selection(
            &mut app.selected_templates,
            TemplateId::Rich(rich_id)
        ));

        app.sync_instruction_composition();

        let after: Vec<_> = app.model.selected_keys().iter().cloned().collect();
        assert_eq!(after, before);
        assert_eq!(app.model.selection_count(), 2);
        assert!(app.final_instructions.text().contains("synthetic project"));
        assert!(app
            .final_instructions
            .text()
            .contains("2 selected file entries"));
    }

    #[test]
    fn primary_language_variable_substitutes_solo_and_explicit_mixed_values() {
        let (mut app, _fixture, _ctx) = headless_app(1);
        app.model.detection.languages.clear();
        app.model.detection.languages.insert(LanguageKind::Rust);

        let template = &app.rich_templates.templates()[0];
        let single = app.current_template_variables();
        assert_eq!(single.primary_language, "Rust");
        let rendered = expand_template(&template.text, &single);
        assert!(rendered.text.contains("supplied Rust context"));
        assert!(!rendered.text.contains("{{PRIMARY_LANGUAGE}}"));
        assert!(rendered.issues.is_empty());

        app.model
            .detection
            .languages
            .insert(LanguageKind::TypeScript);
        let mixed = app.current_template_variables();
        assert_eq!(mixed.primary_language, "Mixed — Rust + TypeScript");
        let rendered = expand_template(&template.text, &mixed);
        assert!(rendered
            .text
            .contains("supplied Mixed — Rust + TypeScript context"));
        assert!(!rendered.text.contains("{{PRIMARY_LANGUAGE}}"));
        assert!(rendered.issues.is_empty());
    }

    fn run_tree_frame(app: &mut ContextApp, ctx: &egui::Context, events: Vec<egui::Event>) {
        run_tree_frame_with_modifiers(app, ctx, events, egui::Modifiers::NONE);
    }

    fn run_tree_frame_with_modifiers(
        app: &mut ContextApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(720.0, 520.0),
                )),
                events,
                modifiers,
                focused: true,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.files(ui);
                    ui.separator();
                    let _ = ui.button("After-tree focus sentinel");
                });
            },
        );
    }

    fn key_event(key: egui::Key, pressed: bool) -> egui::Event {
        key_event_with_modifiers(key, pressed, egui::Modifiers::NONE)
    }

    fn key_event_with_modifiers(
        key: egui::Key,
        pressed: bool,
        modifiers: egui::Modifiers,
    ) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        }
    }

    fn pointer_button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn group_identity_survives_add_rename_and_unrelated_delete() {
        let first = GroupId(1);
        let selected = GroupId(2);
        let mut groups = vec![
            GroupEditor::new(
                first,
                FileTypeGroup {
                    name: "Existing".into(),
                    extensions: vec!["rs".into()],
                },
            ),
            GroupEditor::new(
                selected,
                FileTypeGroup {
                    name: "Support".into(),
                    extensions: vec!["toml".into()],
                },
            ),
        ];
        let mut selection = Some(selected);
        groups.push(GroupEditor::empty(GroupId(3)));
        groups[1].group.name = "Renamed support".into();
        assert_eq!(groups[1].extension_text, "toml");
        assert_eq!(selection, Some(selected));

        assert!(!remove_group(&mut groups, &mut selection, first));
        assert_eq!(selection, Some(selected));
        assert_eq!(
            groups
                .iter()
                .find(|group| group.id == selected)
                .map(|group| group.group.name.as_str()),
            Some("Renamed support")
        );

        assert!(remove_group(&mut groups, &mut selection, selected));
        assert_eq!(selection, None);
        groups.push(GroupEditor::empty(GroupId(4)));
        assert_eq!(selection, None);
        assert!(groups.iter().all(|group| group.id != selected));
    }

    #[test]
    fn group_extension_buffers_remain_colocated_across_removal_and_readd() {
        let mut groups = vec![GroupEditor::new(
            GroupId(1),
            FileTypeGroup {
                name: "Existing".into(),
                extensions: vec!["rs".into()],
            },
        )];
        groups.push(GroupEditor::empty(GroupId(2)));
        let added = groups.last_mut().unwrap();
        assert!(added.extension_text.is_empty());
        added.extension_text = " toml, md, ".into();
        added.apply_extension_text();
        assert_eq!(added.group.extensions, ["toml", "md"]);
        assert_eq!(added.extension_text, " toml, md, ");
        groups.remove(0);
        assert_eq!(groups[0].extension_text, " toml, md, ");
        groups.push(GroupEditor::empty(GroupId(3)));
        assert!(groups[1].extension_text.is_empty());
        groups[1].extension_text = "json".into();
        groups[1].apply_extension_text();
        assert_eq!(groups[1].group.extensions, ["json"]);
        assert_eq!(groups[0].group.extensions, ["toml", "md"]);
    }

    #[test]
    fn headless_tree_arrows_survive_projection_change_and_keep_native_ids_scoped() {
        let (mut app, _fixture, ctx) = headless_app(6);
        run_tree_frame(&mut app, &ctx, Vec::new());
        let first = relative("file-0000.rs");
        let second = relative("file-0001.rs");
        let epoch = app.model.project_epoch();
        let anchor = tree_anchor_id(epoch);
        let first_ids: std::collections::HashSet<_> = app
            .tree_widgets
            .iter()
            .filter(|widget| widget.key == first)
            .map(|widget| widget.id)
            .collect();
        let second_ids_before: std::collections::HashSet<_> = app
            .tree_widgets
            .iter()
            .filter(|widget| widget.key == second)
            .map(|widget| widget.id)
            .collect();
        assert!(!first_ids.is_empty());
        assert!(!second_ids_before.is_empty());
        assert!(first_ids.is_disjoint(&second_ids_before));
        assert!(app
            .tree_widgets
            .iter()
            .all(|widget| widget.project_epoch == epoch));
        assert_ne!(
            tree_control_id(epoch, &second, "file-checkbox"),
            tree_control_id(epoch + 1, &second, "file-checkbox")
        );

        let first_label = app
            .tree_widgets
            .iter()
            .find(|widget| widget.id == tree_row_click_id(epoch, &first))
            .expect("first visible tree label was registered");
        let click = first_label.rect.center();
        run_tree_frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::PointerMoved(click),
                pointer_button(click, true),
            ],
        );
        run_tree_frame(&mut app, &ctx, vec![pointer_button(click, false)]);
        assert_eq!(app.tree.focused(), Some(&first));
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(anchor));
        let selected_before = app.model.selected_keys().clone();

        // No settling frame between the click-focus transfer and the first
        // navigation key: egui has not yet installed the anchor lock filter.
        run_tree_frame(&mut app, &ctx, vec![key_event(egui::Key::ArrowDown, true)]);
        assert_eq!(app.tree.focused(), Some(&second));
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(anchor));

        app.tree.set_filter("file-0001.rs".into());
        run_tree_frame(&mut app, &ctx, vec![key_event(egui::Key::ArrowDown, false)]);
        assert_eq!(app.tree.focused(), Some(&second));
        assert_eq!(app.model.selected_keys(), &selected_before);
        let second_ids_after: std::collections::HashSet<_> = app
            .tree_widgets
            .iter()
            .filter(|widget| widget.key == second)
            .map(|widget| widget.id)
            .collect();
        assert_eq!(second_ids_before, second_ids_after);
    }

    #[test]
    fn headless_tab_reconciles_row_focus_and_text_arrows_are_not_intercepted() {
        let (mut app, _fixture, ctx) = headless_app(4);
        run_tree_frame(&mut app, &ctx, Vec::new());
        let first = relative("file-0000.rs");
        let epoch = app.model.project_epoch();
        let anchor = tree_anchor_id(epoch);

        ctx.memory_mut(|memory| memory.request_focus(anchor));
        run_tree_frame(&mut app, &ctx, Vec::new());
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(anchor));
        assert_eq!(app.tree.focused(), Some(&first));
        let selected_before = app.model.selected_keys().clone();
        app.manage_groups = true;
        run_tree_frame(&mut app, &ctx, vec![key_event(egui::Key::ArrowDown, true)]);
        assert_eq!(app.tree.focused(), Some(&first));
        assert_eq!(app.model.selected_keys(), &selected_before);
        app.manage_groups = false;
        run_tree_frame(&mut app, &ctx, vec![key_event(egui::Key::ArrowDown, false)]);

        run_tree_frame(&mut app, &ctx, vec![key_event(egui::Key::Tab, true)]);
        let after_tab = ctx.memory(|memory| memory.focused());
        assert_ne!(after_tab, Some(anchor));
        assert_eq!(app.tree.focused(), None);

        let selected_before = app.model.selected_keys().clone();
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("project-tree-filter")));
        run_tree_frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::Text("file-0000.rs".into()),
                key_event(egui::Key::ArrowLeft, true),
            ],
        );
        assert_eq!(app.tree.filter_text, "file-0000.rs");
        assert_eq!(app.tree.focused(), None);
        assert_eq!(app.model.selected_keys(), &selected_before);

        run_tree_frame(&mut app, &ctx, vec![key_event(egui::Key::ArrowLeft, false)]);
        app.tree.set_filter(String::new());
        run_tree_frame(&mut app, &ctx, Vec::new());
        let mut entered_tree = false;
        for _ in 0..5 {
            run_tree_frame(&mut app, &ctx, vec![key_event(egui::Key::Tab, true)]);
            if ctx.memory(|memory| memory.focused()) == Some(anchor) {
                entered_tree = true;
                break;
            }
            run_tree_frame(&mut app, &ctx, vec![key_event(egui::Key::Tab, false)]);
        }
        assert!(entered_tree, "Tab should reach the tree focus anchor");
        let focused = app.tree.focused().cloned().unwrap();
        let rows = app.tree.visible_rows();
        let index = rows.iter().position(|row| row.key == focused).unwrap();
        let expected = rows[index + 1].key.clone();
        run_tree_frame(&mut app, &ctx, vec![key_event(egui::Key::ArrowDown, true)]);
        assert_eq!(app.tree.focused(), Some(&expected));
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(anchor));
    }

    #[test]
    fn headless_offscreen_arrow_target_is_restored_after_scroll_without_stealing_focus() {
        let (mut app, _fixture, ctx) = headless_app(128);
        run_tree_frame(&mut app, &ctx, Vec::new());
        let stats = app.tree.render_stats();
        let visible = app.tree.visible_rows();
        assert!(stats.rendered_end < visible.len());
        let origin = visible[stats.rendered_end - 1].key.clone();
        let target = visible[stats.rendered_end].key.clone();
        let epoch = app.model.project_epoch();
        let anchor = tree_anchor_id(epoch);

        ctx.memory_mut(|memory| memory.request_focus(anchor));
        run_tree_frame(&mut app, &ctx, Vec::new());
        app.tree.set_focused(Some(origin));
        let selected_before = app.model.selected_keys().clone();

        run_tree_frame(&mut app, &ctx, vec![key_event(egui::Key::ArrowDown, true)]);
        assert_eq!(app.tree.focused(), Some(&target));

        run_tree_frame(&mut app, &ctx, vec![key_event(egui::Key::ArrowDown, false)]);
        for _ in 0..5 {
            let stats = app.tree.render_stats();
            if (stats.rendered_start..stats.rendered_end)
                .any(|index| app.tree.visible_rows()[index].key == target)
            {
                break;
            }
            run_tree_frame(&mut app, &ctx, Vec::new());
        }
        let stats = app.tree.render_stats();
        assert!((stats.rendered_start..stats.rendered_end)
            .any(|index| app.tree.visible_rows()[index].key == target));
        assert_eq!(app.tree.focused(), Some(&target));
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(anchor));
        assert_eq!(app.model.selected_keys(), &selected_before);
    }

    #[test]
    fn empty_folder_rules_can_be_reversed_before_any_eligible_child_arrives() {
        let empty = SelectionCounts::default();
        assert!(folder_selection_target(empty, None));
        assert!(folder_selection_target(empty, Some(false)));
        assert!(!folder_selection_target(empty, Some(true)));

        let partial = SelectionCounts {
            eligible_files: 3,
            selected_files: 1,
            ..SelectionCounts::default()
        };
        assert!(folder_selection_target(partial, None));
        let all = SelectionCounts {
            eligible_files: 3,
            selected_files: 3,
            ..SelectionCounts::default()
        };
        assert!(!folder_selection_target(all, Some(true)));
    }

    #[test]
    fn preview_text_focus_preserves_the_stable_tree_target_without_tree_key_interception() {
        let (mut app, _fixture, ctx) = headless_app(3);
        let key = relative("file-0000.rs");
        let epoch = app.model.project_epoch();
        let text_id = preview_text_id(epoch, app.model.catalog_epoch(), &key);
        app.tree.set_focused(Some(key.clone()));
        app.preview.selected_key = Some(key.clone());
        app.tree.prepare_projection();
        let selected_before = app.model.selected_keys().clone();
        let mut read_only = "synthetic preview";
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(720.0, 520.0),
                )),
                focused: true,
                ..Default::default()
            },
            |ctx| {
                ctx.memory_mut(|memory| memory.request_focus(text_id));
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add(egui::TextEdit::multiline(&mut read_only).id(text_id));
                });
            },
        );
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(text_id));
        app.reconcile_tree_focus(&ctx, Vec::new());
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(720.0, 520.0),
                )),
                events: vec![key_event(egui::Key::ArrowDown, true)],
                focused: true,
                ..Default::default()
            },
            |ctx| {
                app.tree_keyboard(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add(egui::TextEdit::multiline(&mut read_only).id(text_id));
                });
            },
        );

        assert_eq!(ctx.memory(|memory| memory.focused()), Some(text_id));
        assert_eq!(app.tree.focused(), Some(&key));
        assert_eq!(app.model.selected_keys(), &selected_before);
    }

    #[test]
    fn filename_path_search_preview_does_not_reuse_a_previous_original_line_jump() {
        let (mut app, _fixture, ctx) = headless_app(3);
        let key = relative("file-0000.rs");
        app.preview.pending_line = Some(17);
        app.preview.pending_line_key = Some(key.clone());
        app.preview.line_input = "17".into();
        app.open_preview_at(key.clone(), None, &ctx);
        assert_eq!(app.tree.focused(), Some(&key));
        assert_eq!(app.preview.pending_line, None);
        assert_eq!(app.preview.pending_line_key, None);
        assert!(app.preview.line_input.is_empty());
    }

    #[test]
    fn preview_buffer_is_read_only_but_unicode_selection_is_copyable() {
        let original = "fn café() { value = \"kept\"; }\n";
        let mut read_only = original;
        let ctx = egui::Context::default();
        let id = egui::Id::new("test-read-only-preview");
        ctx.memory_mut(|memory| memory.request_focus(id));
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(480.0, 240.0),
                )),
                events: vec![egui::Event::Text("mutated".into())],
                focused: true,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut read_only)
                            .id(id)
                            .interactive(true),
                    );
                });
            },
        );
        assert_eq!(read_only, original);

        let text = "aé界z";
        let mut state = egui::widgets::text_edit::TextEditState::default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(1),
                egui::text::CCursor::new(3),
            )));
        let selection = preview_selection_range(text, &state).unwrap();
        assert_eq!(&text[selection], "é界");
    }

    #[test]
    fn ctrl_a_selects_all_only_when_the_tree_anchor_owns_focus() {
        let (mut app, _fixture, ctx) = headless_app(4);
        let first = relative("file-0000.rs");
        app.model.choose(first.clone(), false);
        app.sync_tree();
        let partial = app.model.selected_keys().clone();
        let command_a = key_event_with_modifiers(egui::Key::A, true, egui::Modifiers::COMMAND);
        run_tree_frame_with_modifiers(
            &mut app,
            &ctx,
            vec![command_a.clone()],
            egui::Modifiers::COMMAND,
        );
        assert_eq!(app.model.selected_keys(), &partial);

        let anchor = tree_anchor_id(app.model.project_epoch());
        ctx.memory_mut(|memory| memory.request_focus(anchor));
        run_tree_frame_with_modifiers(
            &mut app,
            &ctx,
            vec![command_a.clone()],
            egui::Modifiers::COMMAND,
        );
        assert_eq!(app.model.selection_count(), 4);
        assert!(app.model.selected(&first));

        app.model.choose(first.clone(), false);
        let after_deselect = app.model.selected_keys().clone();
        ctx.memory_mut(|memory| {
            memory.request_focus(egui::Id::new("project-tree-filter"));
        });
        run_tree_frame_with_modifiers(&mut app, &ctx, vec![command_a], egui::Modifiers::COMMAND);
        assert_eq!(app.model.selected_keys(), &after_deselect);
    }

    #[test]
    fn compact_layout_threshold_keeps_a_tabbed_route_for_small_windows() {
        assert!(compact_layout(760.0));
        assert!(compact_layout(COMPACT_LAYOUT_WIDTH - 0.1));
        assert!(!compact_layout(COMPACT_LAYOUT_WIDTH));
        assert!(compact_layout(f32::NAN));
    }

    fn resolved_test_root(path: &Path) -> ResolvedRoot {
        let path = path.canonicalize().unwrap();
        let identity = DirectoryChain::capture(&path).unwrap().leaf();
        ResolvedRoot { path, identity }
    }

    fn folder_dispatch_error_after_change(
        root: ResolvedRoot,
        key: RelativeKey,
        change: impl FnOnce(),
    ) -> io::Error {
        // The requested directory was safe when queued. Block the worker
        // before its dispatch so the replacement needs no timing or OS opener.
        let expected = root.path.join(key.as_path());
        dispatch_context_folder(&root, &key, true, &Cancellation::default(), |path| {
            assert_eq!(path, expected);
            Ok(())
        })
        .unwrap();
        let (release_tx, release_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let work = Job::start(
            Arc::new(move || {
                let _ = done_tx.send(());
            }),
            move |cancel| {
                release_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("synthetic folder worker was not released");
                dispatch_context_folder(&root, &key, true, cancel, |path| {
                    panic!("unsafe path was sent to the file manager: {path:?}");
                })
            },
        )
        .unwrap();
        change();
        release_tx.send(()).unwrap();
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("synthetic folder worker did not finish");
        work.poll().unwrap().unwrap().unwrap_err()
    }

    #[test]
    fn folder_dispatch_rejects_a_directory_replaced_by_a_file() {
        let fixture = tempfile::tempdir().unwrap();
        let folder = fixture.path().join("folder");
        fs::create_dir(&folder).unwrap();
        let error = folder_dispatch_error_after_change(
            resolved_test_root(fixture.path()),
            relative("folder"),
            || {
                fs::remove_dir(&folder).unwrap();
                fs::write(&folder, "synthetic replacement").unwrap();
            },
        );
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn folder_dispatch_rejects_a_link_inserted_in_the_target_chain() {
        let fixture = tempfile::tempdir().unwrap();
        let project = fixture.path().join("project");
        let branch = project.join("branch");
        let outside = fixture.path().join("outside");
        fs::create_dir_all(branch.join("folder")).unwrap();
        fs::create_dir_all(outside.join("folder")).unwrap();
        let error = folder_dispatch_error_after_change(
            resolved_test_root(&project),
            relative("branch/folder"),
            || {
                fs::remove_dir_all(&branch).unwrap();
                #[cfg(windows)]
                {
                    let status = std::process::Command::new("cmd")
                        .args(["/C", "mklink", "/J"])
                        .arg(&branch)
                        .arg(&outside)
                        .output()
                        .unwrap();
                    assert!(status.status.success(), "{status:?}");
                }
                #[cfg(unix)]
                std::os::unix::fs::symlink(&outside, &branch).unwrap();
            },
        );
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
    }

    #[test]
    fn folder_dispatch_rejects_a_replaced_project_root() {
        let fixture = tempfile::tempdir().unwrap();
        let project = fixture.path().join("project");
        fs::create_dir_all(project.join("folder")).unwrap();
        let error = folder_dispatch_error_after_change(
            resolved_test_root(&project),
            relative("folder"),
            || {
                fs::rename(&project, fixture.path().join("old root")).unwrap();
                fs::create_dir_all(project.join("folder")).unwrap();
            },
        );
        assert!(
            error.to_string().contains("project directory changed"),
            "{error}"
        );
    }

    #[test]
    fn folder_dispatch_for_root_level_file_opens_only_the_project_directory() {
        let fixture = tempfile::tempdir().unwrap();
        fs::write(fixture.path().join("source.rs"), "synthetic").unwrap();
        let root = resolved_test_root(fixture.path());
        dispatch_context_folder(
            &root,
            &relative("source.rs"),
            false,
            &Cancellation::default(),
            |path| {
                assert_eq!(path, root.path);
                Ok(())
            },
        )
        .unwrap();
    }

    #[test]
    fn late_folder_launcher_result_does_not_replace_newer_context_feedback() {
        let (mut app, _fixture, _ctx) = headless_app(1);
        let (release_tx, release_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let work = Job::start(
            Arc::new(move || {
                let _ = done_tx.send(());
            }),
            move |_| {
                release_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("synthetic launcher was not released");
                Err(io::Error::other("synthetic launcher failure"))
            },
        )
        .unwrap();
        app.context_launch = Some(ContextLaunchJob {
            project_epoch: app.model.project_epoch(),
            action_revision: app.context_action_revision,
            description: "file manager for synthetic folder".into(),
            work,
        });
        app.set_context_feedback("newer context action");
        release_tx.send(()).unwrap();
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("synthetic launcher did not finish");

        app.poll_context_launch();
        assert_eq!(
            app.context_feedback.as_deref(),
            Some("newer context action")
        );
    }

    #[test]
    fn detection_summary_labels_auto_mixed_and_unknown_projects() {
        let mut report = DetectionReport::default();
        assert_eq!(
            detection_summary(&report),
            "Auto — Unknown (no observed extensions)"
        );
        report.extensions.insert("custom".into(), 2);
        assert_eq!(
            detection_summary(&report),
            "Auto — Unknown (observed .custom (2))"
        );
        report.languages.insert(LanguageKind::Rust);
        assert_eq!(detection_summary(&report), "Auto — Rust");
        report.languages.insert(LanguageKind::TypeScript);
        assert_eq!(detection_summary(&report), "Mixed — Rust + TypeScript");
    }
}
