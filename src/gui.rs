//! Owned egui application; project actions and export actions are independent.
use crate::{
    app_controller::{parse_path, Controller, SelectionSource},
    app_job::ExportStage,
    catalog::{Entry, EntryKind, EntryState},
    catalog_policy::Reason,
    context::{Progress, RelativeKey, SecondaryStatus},
    detection::DetectionReport,
    filetypes::{load_filetypes, save_filetypes, FileTypeGroup},
    preferences::{same_path, Preferences},
    presets::{load_presets, save_presets, PresetCommand},
    tree::{FileTree, SelectionCounts, TriState, VisibleRow, ROW_HEIGHT},
};
use eframe::egui;
use rfd::FileDialog;
use std::{io, path::PathBuf, sync::Arc};

pub(crate) struct ContextApp {
    model: Controller,
    tree: FileTree,
    tree_widgets: Vec<TreeWidgetFocus>,
    settings_path: Option<PathBuf>,
    settings_error: Option<String>,
    path: String,
    submitted_text: Option<String>,
    destination: String,
    commands: String,
    presets: Vec<PresetCommand>,
    preset: Option<usize>,
    groups: Vec<GroupEditor>,
    next_group_id: u64,
    group: Option<GroupId>,
    manage_presets: bool,
    manage_groups: bool,
    compact_settings: bool,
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
    rect: egui::Rect,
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
        let ctx = ctx.clone();
        let groups = load_filetypes(false)
            .into_iter()
            .enumerate()
            .map(|(i, group)| GroupEditor::new(GroupId(i as u64 + 1), group))
            .collect::<Vec<_>>();
        let next_group_id = groups.len() as u64 + 1;
        Ok(Self {
            model: Controller::new(cwd, prefs, Arc::new(move || ctx.request_repaint()))?,
            tree: FileTree::default(),
            tree_widgets: Vec::new(),
            settings_path,
            settings_error,
            path: String::new(),
            submitted_text: None,
            destination: "tags_output.txt".into(),
            commands: String::new(),
            presets: load_presets(false),
            preset: None,
            groups,
            next_group_id,
            group: None,
            manage_presets: false,
            manage_groups: false,
            compact_settings: false,
        })
    }

    fn output(&self) -> PathBuf {
        PathBuf::from(self.destination.trim())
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
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            let ready = self.model.can_export(&output);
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
            if ready
                && shortcuts
                && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter))
            {
                action = Some(ui.input(|i| i.modifiers.shift));
            }
            if let Some(job) = &self.model.export {
                ui.spinner();
                ui.label(match *job.stage.lock().unwrap() {
                    ExportStage::Preparing => "Preparing…".into(),
                    ExportStage::Engine(Progress::Planning { candidates }) => {
                        format!("Preparing… {candidates} files checked")
                    }
                    ExportStage::Engine(Progress::Rendering { processed, total }) => {
                        format!("Writing… {processed}/{total} files processed")
                    }
                    ExportStage::Engine(Progress::Publishing) => "Finalizing…".into(),
                    ExportStage::Copying => "Saved; copying…".into(),
                });
                if ui.button("Cancel").clicked() {
                    job.work.cancel.cancel();
                }
            }
        });
        if let Some(copy) = action {
            let presets = self
                .preset
                .and_then(|i| self.presets.get(i))
                .map(|p| p.text.clone())
                .into_iter()
                .collect();
            self.model
                .generate(output, self.commands.clone(), presets, copy);
        }
        if self.model.closing {
            ui.label("Closing after export cleanup…");
        }
        if !self.model.export_status.is_empty() {
            ui.label(&self.model.export_status);
        }
        if let Some(saved) = &self.model.saved {
            let result = &saved.summary;
            ui.label(format!(
                "Last saved: {} ({} files, {} skipped)",
                result.output_path.display(),
                result.counts.files_written,
                result.counts.files_skipped
            ));
            if saved.draft != self.model.draft {
                ui.label("Draft differs from this export.");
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
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        ui.heading("Context settings");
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
        ui.heading("AI instructions");
        let before = self.preset;
        egui::ComboBox::from_label("Preset")
            .selected_text(
                self.preset
                    .and_then(|i| self.presets.get(i))
                    .map_or("None", |p| p.name.as_str()),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.preset, None, "None");
                for (i, preset) in self.presets.iter().enumerate() {
                    ui.selectable_value(&mut self.preset, Some(i), &preset.name);
                }
            });
        if before != self.preset {
            self.model.changed();
        }
        if ui.small_button("Manage presets…").clicked() {
            self.manage_presets = true;
        }
        if let Some(preset) = self.preset.and_then(|i| self.presets.get(i)) {
            ui.collapsing("Preset text", |ui| {
                ui.label(&preset.text);
            });
        }
        ui.label("Additional instructions");
        if ui
            .add(
                egui::TextEdit::multiline(&mut self.commands)
                    .desired_width(f32::INFINITY)
                    .desired_rows(6),
            )
            .changed()
        {
            self.model.changed();
        }
    }

    fn update_group(&mut self) {
        self.model.set_group(
            self.group
                .and_then(|id| self.groups.iter().find(|group| group.id == id))
                .map(|g| g.group.extensions.clone()),
        );
    }

    fn files(&mut self, ui: &mut egui::Ui) {
        ui.heading("Project files");
        ui.label("Check the files to include. Drop a folder to load it, or files to select them.");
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
            self.tree.record_rendered_range(0..0);
            self.reconcile_tree_focus(ui.ctx(), Vec::new());
            return;
        }

        let mut actions = Vec::new();
        let mut rendered_widgets = Vec::new();
        let rendered_range = {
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
                        let row_text = tree_row_text(
                            row,
                            entry,
                            counts,
                            selected,
                            model.selection_source(&row.key),
                            folder_rule,
                            complete,
                        );
                        let tooltip = tree_row_tooltip(
                            row,
                            entry,
                            counts,
                            selected,
                            model.selection_source(&row.key),
                            folder_rule,
                            complete,
                        );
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
        self.tree
            .record_rendered_range(rendered_range.inner.clone());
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
            if self.manage_groups || self.manage_presets {
                egui::Sense::hover()
            } else {
                egui::Sense::focusable_noninteractive()
            },
        );
        if self.manage_groups || self.manage_presets {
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
                TreeAction::FolderSelection { key, include } => {
                    self.model.choose_folder(key, include)
                }
            }
        }
        self.reconcile_tree_focus(ui.ctx(), rendered_widgets);
        self.sync_tree();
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
        if self.manage_groups || self.manage_presets || self.model.closing {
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
                if ui.button("Save changes").clicked() {
                    let groups: Vec<_> = self
                        .groups
                        .iter()
                        .map(|editor| editor.group.clone())
                        .collect();
                    save_filetypes(&groups);
                }
            });
        if group_changed {
            self.update_group();
        }
        egui::Window::new("Preset Manager")
            .open(&mut self.manage_presets)
            .vscroll(true)
            .show(ctx, |ui| {
                let mut remove = None;
                for (i, preset) in self.presets.iter_mut().enumerate() {
                    egui::CollapsingHeader::new(&preset.name)
                        .id_salt(i)
                        .show(ui, |ui| {
                            ui.text_edit_singleline(&mut preset.name);
                            if ui.text_edit_multiline(&mut preset.text).changed()
                                && self.preset == Some(i)
                            {
                                self.model.changed();
                            }
                            if ui.button("Delete preset").clicked() {
                                remove = Some(i);
                            }
                        });
                }
                if let Some(i) = remove {
                    self.presets.remove(i);
                    self.preset = adjusted_index(self.preset, i);
                    self.model.changed();
                }
                if ui.button("Add preset").clicked() {
                    self.presets.push(PresetCommand {
                        name: "New preset".into(),
                        text: String::new(),
                    });
                }
                if ui.button("Save changes").clicked() {
                    save_presets(&self.presets);
                }
            });
    }
}

enum TreeAction {
    Focus(RelativeKey),
    ToggleExpansion(RelativeKey),
    FileSelection { key: RelativeKey, include: bool },
    FolderSelection { key: RelativeKey, include: bool },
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

fn adjusted_index(selected: Option<usize>, removed: usize) -> Option<usize> {
    selected.and_then(|index| {
        (index != removed).then(|| if index > removed { index - 1 } else { index })
    })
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
                if selected {
                    "Full source · Full detail"
                } else {
                    "Not included"
                },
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
            lines.push(format!(
                "Coverage/detail: {}",
                if selected {
                    "Full source / Full detail"
                } else {
                    "Not included; Full source / Full detail is the default"
                }
            ));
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

impl eframe::App for ContextApp {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) {
            self.model.close();
            if self.model.export.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
        }
        if let Some(root) = self.model.poll(&self.output()) {
            if self.submitted_text.take().as_ref() == Some(&self.path) {
                self.path = root.display().to_string();
            }
        }
        self.sync_tree();
        if self.model.closing && self.model.export.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if let Some(size) = ctx.input(|i| i.viewport().inner_rect.map(|r| r.size())) {
            if size.x >= 540. && size.y >= 420. {
                self.model.prefs.size = [size.x, size.y];
            }
        }
        let shortcuts = !self.manage_groups && !self.manage_presets && !self.model.closing;
        if shortcuts && self.model.export.is_none() {
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::O)) {
                self.browse();
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::L)) {
                ctx.memory_mut(|m| m.request_focus(egui::Id::new("project-path")));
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
        egui::TopBottomPanel::bottom("output").show(ctx, |ui| {
            self.output_panel(ui, shortcuts);
            if let Some(error) = &self.settings_error {
                ui.label(error);
            }
        });
        let narrow = ctx.screen_rect().width() < 760.;
        if narrow {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.compact_settings, false, "Files");
                    ui.selectable_value(&mut self.compact_settings, true, "Settings");
                });
                if self.compact_settings {
                    egui::ScrollArea::vertical().show(ui, |ui| self.settings(ui));
                } else {
                    self.files(ui);
                }
            });
        } else {
            let panel = egui::SidePanel::right("settings")
                .resizable(true)
                .width_range(220. ..=440.)
                .default_width(self.model.prefs.settings_width)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| self.settings(ui))
                });
            self.model.prefs.settings_width = panel.response.rect.width();
            egui::CentralPanel::default().show(ctx, |ui| self.files(ui));
        }
        self.managers(ctx);
    }
}

impl Drop for ContextApp {
    fn drop(&mut self) {
        self.model.close();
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
        let model = Controller::new(
            cwd,
            Preferences::default(),
            Arc::new(move || {
                let _ = send.send(());
            }),
        )
        .unwrap();
        let mut app = ContextApp {
            model,
            tree: FileTree::default(),
            tree_widgets: Vec::new(),
            settings_path: None,
            settings_error: None,
            path: root.display().to_string(),
            submitted_text: None,
            destination: output.display().to_string(),
            commands: String::new(),
            presets: Vec::new(),
            preset: None,
            groups: Vec::new(),
            next_group_id: 1,
            group: None,
            manage_presets: false,
            manage_groups: false,
            compact_settings: false,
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
        (app, fixture, egui::Context::default())
    }

    fn run_tree_frame(app: &mut ContextApp, ctx: &egui::Context, events: Vec<egui::Event>) {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(720.0, 520.0),
                )),
                events,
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
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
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
