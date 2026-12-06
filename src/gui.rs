//! Owned egui application; project actions and export actions are independent.
use crate::{
    app_controller::{parse_path, Controller},
    app_job::ExportStage,
    catalog::{EntryKind, EntryState},
    context::{Progress, SecondaryStatus},
    filetypes::{load_filetypes, save_filetypes, FileTypeGroup},
    preferences::{same_path, Preferences},
    presets::{load_presets, save_presets, PresetCommand},
};
use eframe::egui;
use rfd::FileDialog;
use std::{io, path::PathBuf, sync::Arc};

pub(crate) struct ContextApp {
    model: Controller,
    settings_path: Option<PathBuf>,
    settings_error: Option<String>,
    path: String,
    submitted_text: Option<String>,
    destination: String,
    commands: String,
    presets: Vec<PresetCommand>,
    preset: Option<usize>,
    groups: Vec<GroupEditor>,
    group: Option<usize>,
    manage_presets: bool,
    manage_groups: bool,
    compact_settings: bool,
}

struct GroupEditor {
    group: FileTypeGroup,
    extension_text: String,
}

impl GroupEditor {
    fn new(group: FileTypeGroup) -> Self {
        Self {
            extension_text: group.extensions.join(", "),
            group,
        }
    }

    fn empty() -> Self {
        Self::new(FileTypeGroup {
            name: "New group".into(),
            extensions: vec![],
        })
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
            .map(GroupEditor::new)
            .collect();
        Ok(Self {
            model: Controller::new(cwd, prefs, Arc::new(move || ctx.request_repaint()))?,
            settings_path,
            settings_error,
            path: String::new(),
            submitted_text: None,
            destination: "tags_output.txt".into(),
            commands: String::new(),
            presets: load_presets(false),
            preset: None,
            groups,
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
                "{} · {} files · {} selected",
                self.model.scan_status,
                self.model.counts.admitted_files,
                self.model.selection_count()
            ));
        });
        if !self.model.detection.projects.is_empty() || !self.model.detection.languages.is_empty() {
            ui.label(format!(
                "Detected: {:?} {:?}",
                self.model.detection.projects, self.model.detection.languages
            ));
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
                    .and_then(|i| self.groups.get(i))
                    .map_or("Auto", |g| g.group.name.as_str()),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.group, None, "Auto");
                for (i, group) in self.groups.iter().enumerate() {
                    ui.selectable_value(&mut self.group, Some(i), &group.group.name);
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
                .and_then(|i| self.groups.get(i))
                .map(|g| g.group.extensions.clone()),
        );
    }

    fn files(&mut self, ui: &mut egui::Ui) {
        ui.heading("Project files");
        ui.label("Check the files to include. Drop a folder to load it, or files to select them.");
        if self.model.rows.is_empty() {
            return;
        }
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical().show_rows(ui, height, self.model.rows.len(), |ui, range| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            for i in range {
                let row = &self.model.rows[i];
                let mut checked = self.model.selected(&row.key);
                let enabled = row.kind == EntryKind::File && row.state == EntryState::Admitted;
                let name = row.key.as_path().display().to_string();
                let changed = ui
                    .push_id(row.key.as_path(), |ui| {
                        ui.add_enabled(enabled, egui::Checkbox::new(&mut checked, &name))
                            .on_hover_text(format!(
                                "{name}\n{:?} · {:?} {:?}",
                                row.state, row.reason, row.detection.recommendations
                            ))
                            .changed()
                    })
                    .inner;
                if changed {
                    self.model.choose(row.key.clone(), checked);
                }
            }
        });
    }

    fn managers(&mut self, ctx: &egui::Context) {
        let mut group_changed = false;
        egui::Window::new("File Type Manager")
            .open(&mut self.manage_groups)
            .vscroll(true)
            .show(ctx, |ui| {
                let mut remove = None;
                for (i, editor) in self.groups.iter_mut().enumerate() {
                    egui::CollapsingHeader::new(&editor.group.name)
                        .id_salt(i)
                        .show(ui, |ui| {
                            ui.text_edit_singleline(&mut editor.group.name);
                            if ui.button("Delete group").clicked() {
                                remove = Some(i);
                            }
                            ui.label("Extensions (comma separated)");
                            // Keep the editing buffer even when a trailing comma has
                            // not yet been followed by the next extension.
                            if ui
                                .text_edit_singleline(&mut editor.extension_text)
                                .changed()
                            {
                                editor.apply_extension_text();
                                group_changed |= self.group == Some(i);
                            }
                        });
                }
                if let Some(i) = remove {
                    self.groups.remove(i);
                    self.group = adjusted_index(self.group, i);
                    group_changed = true;
                }
                if ui.button("Add group").clicked() {
                    self.groups.push(GroupEditor::empty());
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

fn adjusted_index(selected: Option<usize>, removed: usize) -> Option<usize> {
    selected.and_then(|i| (i != removed).then(|| if i > removed { i - 1 } else { i }))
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

    #[test]
    fn group_editor_add_edit_delete_and_readd_keep_each_own_buffer() {
        let mut editors = vec![GroupEditor::new(FileTypeGroup {
            name: "Existing".into(),
            extensions: vec!["rs".into()],
        })];
        editors.push(GroupEditor::empty());
        let added = editors.last_mut().unwrap();
        assert!(added.extension_text.is_empty());
        added.extension_text = " toml, md, ".into();
        added.apply_extension_text();
        assert_eq!(added.group.extensions, ["toml", "md"]);
        assert_eq!(added.extension_text, " toml, md, ");
        editors.remove(0);
        assert_eq!(adjusted_index(Some(1), 0), Some(0));
        assert_eq!(editors[0].extension_text, " toml, md, ");
        editors.push(GroupEditor::empty());
        assert!(editors[1].extension_text.is_empty());
        editors[1].extension_text = "json".into();
        editors[1].apply_extension_text();
        assert_eq!(editors[1].group.extensions, ["json"]);
        assert_eq!(editors[0].group.extensions, ["toml", "md"]);
    }
}
