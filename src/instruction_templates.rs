//! Rich, versioned GUI instruction templates and plain-text composition.
//!
//! Rich templates support only these plain substitutions:
//! `{{PROJECT_NAME}}`, `{{PRIMARY_LANGUAGE}}`, `{{TASK_DESCRIPTION}}`,
//! `{{SELECTED_FILE_COUNT}}`, `{{OUTPUT_REQUIREMENTS}}`,
//! `{{ACCEPTANCE_CRITERIA}}`, `{{CODING_CONSTRAINTS}}`,
//! `{{PROJECT_INSTRUCTIONS}}`, and `{{ADDITIONAL_INSTRUCTIONS}}`.
//! Prefix a placeholder with a backslash to keep it literal, for example
//! `\{{PROJECT_NAME}}` renders as `{{PROJECT_NAME}}`. Unknown or incomplete
//! placeholders are preserved in the text and reported for validation.
//! Substitution is one-pass text replacement; it never evaluates code,
//! expressions, shell commands, or placeholders inside a substituted value.
//!
//! The rich store is deliberately separate from working-directory
//! `presets.json`. Legacy presets retain their `{name, text}` schema and are
//! literal unless their individual composition entry explicitly enables
//! expansion.

use crate::{preferences, presets::PresetCommand};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::HashSet,
    fs,
    io::{self, Error, ErrorKind, Write},
    path::Path,
};

const STORE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum TemplateId {
    /// Legacy IDs are session-stable; the old on-disk schema has no ID field.
    Legacy(u64),
    /// Rich IDs are persisted and remain stable across rename and edit.
    Rich(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TemplateKind {
    Legacy,
    Rich,
}

#[derive(Debug, Clone)]
pub(crate) struct TemplateDefinition {
    pub id: TemplateId,
    pub name: String,
    pub text: String,
    pub kind: TemplateKind,
}

#[derive(Debug, Clone)]
pub(crate) struct LegacyTemplate {
    pub id: u64,
    pub command: PresetCommand,
}

#[derive(Debug, Clone)]
pub(crate) struct LegacyTemplateSet {
    entries: Vec<LegacyTemplate>,
    next_id: u64,
}

impl Default for LegacyTemplateSet {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            next_id: 1,
        }
    }
}

impl LegacyTemplateSet {
    pub(crate) fn from_presets(presets: Vec<PresetCommand>) -> Self {
        let mut next_id = 1;
        let entries = presets
            .into_iter()
            .map(|command| {
                let entry = LegacyTemplate {
                    id: next_id,
                    command,
                };
                next_id = next_id.saturating_add(1);
                entry
            })
            .collect();
        Self { entries, next_id }
    }

    #[cfg(test)]
    pub(crate) fn entries(&self) -> &[LegacyTemplate] {
        &self.entries
    }

    pub(crate) fn entries_mut(&mut self) -> &mut [LegacyTemplate] {
        &mut self.entries
    }

    pub(crate) fn add(&mut self) -> io::Result<TemplateId> {
        let id = self.allocate_id()?;
        self.entries.push(LegacyTemplate {
            id,
            command: PresetCommand {
                name: "New legacy preset".into(),
                text: String::new(),
            },
        });
        Ok(TemplateId::Legacy(id))
    }

    pub(crate) fn duplicate(&mut self, id: u64) -> io::Result<Option<TemplateId>> {
        let Some(mut command) = self
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.command.clone())
        else {
            return Ok(None);
        };
        let new_id = self.allocate_id()?;
        command.name = format!("{} (copy)", command.name);
        self.entries.push(LegacyTemplate {
            id: new_id,
            command,
        });
        Ok(Some(TemplateId::Legacy(new_id)))
    }

    pub(crate) fn remove(&mut self, id: u64) -> bool {
        let Some(index) = self.entries.iter().position(|entry| entry.id == id) else {
            return false;
        };
        self.entries.remove(index);
        true
    }

    pub(crate) fn to_presets(&self) -> Vec<PresetCommand> {
        self.entries
            .iter()
            .map(|entry| entry.command.clone())
            .collect()
    }

    pub(crate) fn definitions(&self) -> Vec<TemplateDefinition> {
        self.entries
            .iter()
            .map(|entry| TemplateDefinition {
                id: TemplateId::Legacy(entry.id),
                name: entry.command.name.clone(),
                text: entry.command.text.clone(),
                kind: TemplateKind::Legacy,
            })
            .collect()
    }

    fn allocate_id(&mut self) -> io::Result<u64> {
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| Error::other("legacy preset identity space is exhausted"))?;
        Ok(id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TemplateSelection {
    pub id: TemplateId,
    /// False by default for legacy presets, whose text must remain literal.
    pub expand_legacy: bool,
}

pub(crate) fn add_selection(selection: &mut Vec<TemplateSelection>, id: TemplateId) -> bool {
    if selection.iter().any(|selected| selected.id == id) {
        return false;
    }
    selection.push(TemplateSelection {
        id,
        expand_legacy: false,
    });
    true
}

pub(crate) fn remove_selection(selection: &mut Vec<TemplateSelection>, id: &TemplateId) -> bool {
    let old_len = selection.len();
    selection.retain(|selected| &selected.id != id);
    selection.len() != old_len
}

pub(crate) fn move_selection(selection: &mut [TemplateSelection], from: usize, to: usize) -> bool {
    if from >= selection.len() || to >= selection.len() || from == to {
        return false;
    }
    selection.swap(from, to);
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct RichTemplate {
    pub id: String,
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub(crate) struct RichTemplateStore {
    templates: Vec<RichTemplate>,
    next_user_id: u64,
}

impl Default for RichTemplateStore {
    fn default() -> Self {
        Self {
            templates: builtins(),
            next_user_id: 1,
        }
    }
}

impl RichTemplateStore {
    #[cfg(test)]
    pub(crate) fn templates(&self) -> &[RichTemplate] {
        &self.templates
    }

    pub(crate) fn templates_mut(&mut self) -> &mut [RichTemplate] {
        &mut self.templates
    }

    pub(crate) fn get(&self, id: &str) -> Option<&RichTemplate> {
        self.templates.iter().find(|template| template.id == id)
    }

    #[cfg(test)]
    pub(crate) fn get_mut(&mut self, id: &str) -> Option<&mut RichTemplate> {
        self.templates.iter_mut().find(|template| template.id == id)
    }

    pub(crate) fn add(&mut self) -> io::Result<TemplateId> {
        let id = self.allocate_id()?;
        self.templates.push(RichTemplate {
            id: id.clone(),
            name: "New rich template".into(),
            text: String::new(),
        });
        Ok(TemplateId::Rich(id))
    }

    pub(crate) fn duplicate(&mut self, id: &str) -> io::Result<Option<TemplateId>> {
        let Some(mut template) = self.get(id).cloned() else {
            return Ok(None);
        };
        let new_id = self.allocate_id()?;
        template.id = new_id.clone();
        template.name = format!("{} (copy)", template.name);
        self.templates.push(template);
        Ok(Some(TemplateId::Rich(new_id)))
    }

    pub(crate) fn remove(&mut self, id: &str) -> bool {
        let Some(index) = self.templates.iter().position(|template| template.id == id) else {
            return false;
        };
        self.templates.remove(index);
        true
    }

    pub(crate) fn definitions(&self) -> Vec<TemplateDefinition> {
        self.templates
            .iter()
            .map(|template| TemplateDefinition {
                id: TemplateId::Rich(template.id.clone()),
                name: template.name.clone(),
                text: template.text.clone(),
                kind: TemplateKind::Rich,
            })
            .collect()
    }

    fn allocate_id(&mut self) -> io::Result<String> {
        loop {
            let next = self.next_user_id;
            self.next_user_id = self
                .next_user_id
                .checked_add(1)
                .ok_or_else(|| Error::other("rich template identity space is exhausted"))?;
            let id = format!("user-{next}");
            if self.templates.iter().all(|template| template.id != id) {
                return Ok(id);
            }
        }
    }

    fn validate(&self) -> io::Result<()> {
        let mut seen = HashSet::with_capacity(self.templates.len());
        for template in &self.templates {
            if template.id.trim().is_empty() {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    "rich template identity must not be empty",
                ));
            }
            if !seen.insert(template.id.as_str()) {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!("duplicate rich template identity {:?}", template.id),
                ));
            }
        }
        Ok(())
    }
}

pub(crate) fn builtins() -> Vec<RichTemplate> {
    [
        (
            "builtin-feature-implementation",
            "Feature implementation",
            "Implement the requested feature for {{PROJECT_NAME}} using the supplied {{PRIMARY_LANGUAGE}} context ({{SELECTED_FILE_COUNT}} selected file entries). Follow the existing project conventions, preserve established behavior, and keep the change focused. Explain important decisions and identify tests for the changed behavior.",
        ),
        (
            "builtin-bug-diagnosis",
            "Bug diagnosis",
            "Diagnose the reported problem in {{PROJECT_NAME}} from the supplied {{SELECTED_FILE_COUNT}} selected file entries. Trace the relevant callers and state transitions, distinguish observed facts from hypotheses, and identify a root cause before proposing a narrowly scoped fix.",
        ),
        (
            "builtin-code-review",
            "Code review",
            "Review the supplied {{PROJECT_NAME}} context for concrete correctness, safety, compatibility, and test-coverage defects. Prioritize actionable findings with affected paths and evidence. Do not report style preferences as defects or assume omitted files were inspected.",
        ),
        (
            "builtin-refactoring",
            "Refactoring",
            "Refactor the supplied {{PRIMARY_LANGUAGE}} code in {{PROJECT_NAME}} while preserving its externally observable behavior. Explain the design improvement, retain compatibility unless explicitly changed, and add focused regression coverage for any altered boundary.",
        ),
        (
            "builtin-performance-analysis",
            "Performance analysis",
            "Analyze likely performance costs in {{PROJECT_NAME}} using only the supplied context. Identify the relevant workload and measurement needed, distinguish measured facts from estimates, and recommend the smallest evidence-based improvement without sacrificing correctness.",
        ),
        (
            "builtin-test-generation",
            "Test generation",
            "Design focused tests for {{PROJECT_NAME}} that establish user-visible behavior and important edge cases. Prefer synthetic temporary fixtures, assert meaningful outcomes rather than implementation details, and do not weaken existing tests.",
        ),
        (
            "builtin-explanation",
            "Explanation",
            "Explain the supplied {{PROJECT_NAME}} code accurately and concisely. Describe the evidenced control/data flow and important invariants, distinguish declarations from runtime behavior, and state clearly when the supplied context is insufficient.",
        ),
        (
            "builtin-documentation",
            "Documentation",
            "Improve documentation for {{PROJECT_NAME}} using only facts established by the supplied context. Keep examples consistent with the actual interfaces, avoid unsupported claims, and preserve unrelated wording and user-authored material.",
        ),
        (
            "builtin-feature-discovery",
            "Feature discovery",
            "Explore the supplied {{PROJECT_NAME}} context for the smallest coherent implementation path for the requested feature. Identify relevant owners, callers, invariants, and tests; separate confirmed behavior from assumptions and do not expand the requested scope.",
        ),
        (
            "builtin-security-review",
            "Security review",
            "Review {{PROJECT_NAME}} for concrete trust-boundary, input-validation, path, persistence, and failure-handling risks visible in the supplied context. State assumptions and exploit preconditions, prioritize realistic findings, and do not imply that this review proves security.",
        ),
        (
            "builtin-architecture-analysis",
            "Architecture analysis",
            "Analyze the evidenced architecture of {{PROJECT_NAME}} in the supplied context. Map the relevant modules and callers, explain existing contracts and constraints, and avoid inferring components or relationships that are not shown.",
        ),
        (
            "builtin-compilation-errors",
            "Compilation errors",
            "Diagnose the reported compilation errors for {{PROJECT_NAME}}. Use the exact diagnostics and supplied declarations/callers, fix the underlying type or ownership issue without weakening checks, and report the verification command and remaining failures accurately.",
        ),
    ]
    .into_iter()
    .map(|(id, name, text)| RichTemplate {
        id: id.into(),
        name: name.into(),
        text: text.into(),
    })
    .collect()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredTemplateFile {
    version: u32,
    next_user_id: u64,
    templates: Vec<RichTemplate>,
}

pub(crate) struct TemplateStoreLoad {
    pub store: RichTemplateStore,
    pub can_save: bool,
    pub issue: Option<String>,
}

pub(crate) fn load_rich_templates() -> TemplateStoreLoad {
    let Some(path) = preferences::rich_templates_location() else {
        return TemplateStoreLoad {
            store: RichTemplateStore::default(),
            can_save: false,
            issue: Some(
                "No per-user configuration directory; rich templates are session-only.".into(),
            ),
        };
    };
    load_rich_templates_at(&path)
}

pub(crate) fn save_rich_templates(store: &RichTemplateStore) -> io::Result<()> {
    let path = preferences::rich_templates_location().ok_or_else(|| {
        Error::new(
            ErrorKind::NotFound,
            "no per-user configuration directory is available",
        )
    })?;
    save_rich_templates_at(&path, store)
}

fn load_rich_templates_at(path: &Path) -> TemplateStoreLoad {
    let failed = |error: io::Error| {
        TemplateStoreLoad {
        store: RichTemplateStore::default(),
        can_save: false,
        issue: Some(format!(
            "Could not load rich templates from {}: {error}. The original file is preserved; repair it before saving.",
            path.display()
        )),
    }
    };
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return TemplateStoreLoad {
                store: RichTemplateStore::default(),
                can_save: true,
                issue: None,
            };
        }
        Err(error) => return failed(error),
    };
    if crate::file_ops::is_link(&metadata) || !metadata.is_file() {
        return failed(Error::new(
            ErrorKind::InvalidData,
            "template store must be a regular, unlinked file",
        ));
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => return failed(error),
    };
    match decode_store(&bytes) {
        Ok(store) => TemplateStoreLoad {
            store,
            can_save: true,
            issue: None,
        },
        Err(error) => failed(error),
    }
}

fn decode_store(bytes: &[u8]) -> io::Result<RichTemplateStore> {
    let stored: StoredTemplateFile = serde_json::from_slice(bytes)?;
    if stored.version != STORE_VERSION {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("unsupported rich template store version {}", stored.version),
        ));
    }
    let mut store = RichTemplateStore {
        templates: stored.templates,
        next_user_id: stored.next_user_id.max(1),
    };
    store.validate()?;
    let next_stored_id = store
        .templates
        .iter()
        .filter_map(|template| template.id.strip_prefix("user-")?.parse::<u64>().ok())
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    store.next_user_id = store.next_user_id.max(next_stored_id.max(1));
    Ok(store)
}

fn save_rich_templates_at(path: &Path, store: &RichTemplateStore) -> io::Result<()> {
    store.validate()?;
    let bytes = serde_json::to_vec_pretty(&StoredTemplateFile {
        version: STORE_VERSION,
        next_user_id: store.next_user_id.max(1),
        templates: store.templates.clone(),
    })?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    match fs::symlink_metadata(path) {
        Ok(metadata) if crate::file_ops::is_link(&metadata) || !metadata.is_file() => {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "template store target must be a regular, unlinked file",
            ))
        }
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct TemplateVariables {
    pub project_name: String,
    pub primary_language: String,
    /// Count of selected file entries before any duplicate-body omission.
    pub selected_file_count: usize,
    pub task_description: String,
    pub coding_constraints: String,
    pub output_requirements: String,
    pub project_instructions: String,
    pub acceptance_criteria: String,
    pub additional_instructions: String,
}

impl TemplateVariables {
    fn get(&self, name: &str) -> Option<Cow<'_, str>> {
        match name {
            "PROJECT_NAME" => Some(Cow::Borrowed(&self.project_name)),
            "PRIMARY_LANGUAGE" => Some(Cow::Borrowed(&self.primary_language)),
            "TASK_DESCRIPTION" => Some(Cow::Borrowed(&self.task_description)),
            "SELECTED_FILE_COUNT" => Some(Cow::Owned(self.selected_file_count.to_string())),
            "OUTPUT_REQUIREMENTS" => Some(Cow::Borrowed(&self.output_requirements)),
            "ACCEPTANCE_CRITERIA" => Some(Cow::Borrowed(&self.acceptance_criteria)),
            "CODING_CONSTRAINTS" => Some(Cow::Borrowed(&self.coding_constraints)),
            "PROJECT_INSTRUCTIONS" => Some(Cow::Borrowed(&self.project_instructions)),
            "ADDITIONAL_INSTRUCTIONS" => Some(Cow::Borrowed(&self.additional_instructions)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TemplateIssue {
    UnresolvedVariable(String),
    MissingTemplate(TemplateId),
    DuplicateSelection(TemplateId),
}

impl std::fmt::Display for TemplateIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnresolvedVariable(token) => {
                write!(f, "Unresolved template variable {token}")
            }
            Self::MissingTemplate(id) => write!(f, "Selected template {id:?} no longer exists"),
            Self::DuplicateSelection(id) => {
                write!(f, "Template {id:?} is selected more than once")
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ComposedInstructions {
    pub text: String,
    pub issues: Vec<TemplateIssue>,
}

struct ExpandedText {
    text: String,
    issues: Vec<TemplateIssue>,
    used_variables: HashSet<String>,
}

pub(crate) fn expand_template(text: &str, variables: &TemplateVariables) -> ComposedInstructions {
    let expanded = expand_text(text, variables);
    ComposedInstructions {
        text: expanded.text,
        issues: expanded.issues,
    }
}

fn expand_text(text: &str, variables: &TemplateVariables) -> ExpandedText {
    let mut output = String::with_capacity(text.len());
    let mut issues = Vec::new();
    let mut used_variables = HashSet::new();
    let mut cursor = 0;

    while cursor < text.len() {
        let rest = &text[cursor..];
        if rest.starts_with(r"\{{") {
            output.push_str("{{");
            let after_open = cursor + 3;
            if let Some(relative_close) = text[after_open..].find("}}") {
                let close = after_open + relative_close;
                output.push_str(&text[after_open..close]);
                output.push_str("}}");
                cursor = close + 2;
            } else {
                output.push_str(&text[after_open..]);
                cursor = text.len();
            }
            continue;
        }

        if rest.starts_with("{{") {
            let body_start = cursor + 2;
            if let Some(relative_close) = text[body_start..].find("}}") {
                let close = body_start + relative_close;
                let name = &text[body_start..close];
                if let Some(value) = variables.get(name) {
                    output.push_str(&value);
                    used_variables.insert(name.to_owned());
                } else {
                    let token = &text[cursor..close + 2];
                    output.push_str(token);
                    push_issue(
                        &mut issues,
                        TemplateIssue::UnresolvedVariable(token.to_owned()),
                    );
                }
                cursor = close + 2;
            } else {
                let token = &text[cursor..];
                output.push_str(token);
                push_issue(
                    &mut issues,
                    TemplateIssue::UnresolvedVariable(format!("{token} (missing closing `}}}}`)")),
                );
                cursor = text.len();
            }
            continue;
        }

        let character = rest
            .chars()
            .next()
            .expect("cursor is before the end of a valid UTF-8 string");
        output.push(character);
        cursor += character.len_utf8();
    }

    ExpandedText {
        text: output,
        issues,
        used_variables,
    }
}

pub(crate) fn compose_templates(
    available: &[TemplateDefinition],
    selected: &[TemplateSelection],
    variables: &TemplateVariables,
) -> ComposedInstructions {
    let mut sections = Vec::new();
    let mut issues = Vec::new();
    let mut used_variables = HashSet::new();
    let mut seen = HashSet::with_capacity(selected.len());

    for selection in selected {
        if !seen.insert(selection.id.clone()) {
            push_issue(
                &mut issues,
                TemplateIssue::DuplicateSelection(selection.id.clone()),
            );
            continue;
        }
        let Some(template) = available
            .iter()
            .find(|template| template.id == selection.id)
        else {
            push_issue(
                &mut issues,
                TemplateIssue::MissingTemplate(selection.id.clone()),
            );
            continue;
        };

        let expand = template.kind == TemplateKind::Rich || selection.expand_legacy;
        if expand {
            let expanded = expand_text(&template.text, variables);
            if !expanded.text.is_empty() {
                sections.push(expanded.text);
            }
            for issue in expanded.issues {
                push_issue(&mut issues, issue);
            }
            used_variables.extend(expanded.used_variables);
        } else if !template.text.is_empty() {
            sections.push(template.text.clone());
        }
    }

    for (name, label, value) in [
        (
            "TASK_DESCRIPTION",
            "Primary task",
            variables.task_description.as_str(),
        ),
        (
            "CODING_CONSTRAINTS",
            "Coding constraints",
            variables.coding_constraints.as_str(),
        ),
        (
            "OUTPUT_REQUIREMENTS",
            "Response format / output requirements",
            variables.output_requirements.as_str(),
        ),
        (
            "PROJECT_INSTRUCTIONS",
            "Project instructions",
            variables.project_instructions.as_str(),
        ),
        (
            "ACCEPTANCE_CRITERIA",
            "Acceptance criteria",
            variables.acceptance_criteria.as_str(),
        ),
        (
            "ADDITIONAL_INSTRUCTIONS",
            "Additional instructions",
            variables.additional_instructions.as_str(),
        ),
    ] {
        if !used_variables.contains(name) && !value.trim().is_empty() {
            sections.push(format!("## {label}\n{value}"));
        }
    }

    ComposedInstructions {
        text: sections.join("\n\n"),
        issues,
    }
}

/// Headless composition uses the same expansion and unused-field rules as
/// the GUI, but only the built-ins listed by the headless discovery command.
pub(crate) fn compose_headless(
    presets: &[PresetCommand],
    requested: &[String],
    variables: &TemplateVariables,
) -> Result<String, String> {
    let mut available = LegacyTemplateSet::from_presets(presets.to_vec()).definitions();
    let mut selected = available
        .iter()
        .map(|template| TemplateSelection {
            id: template.id.clone(),
            expand_legacy: false,
        })
        .collect::<Vec<_>>();
    if !requested.is_empty() {
        let rich = builtins();
        for name in requested {
            let template = if let Some(by_id) = rich.iter().find(|t| t.id == *name) {
                by_id
            } else {
                let mut matches = rich.iter().filter(|t| t.name.eq_ignore_ascii_case(name));
                let found = matches
                    .next()
                    .ok_or_else(|| format!("unknown rich template '{name}'"))?;
                if matches.next().is_some() {
                    return Err(format!(
                        "ambiguous rich template name '{name}'; use its stable ID"
                    ));
                }
                found
            };
            selected.push(TemplateSelection {
                id: TemplateId::Rich(template.id.clone()),
                expand_legacy: false,
            });
        }
        available.extend(rich.into_iter().map(|t| TemplateDefinition {
            id: TemplateId::Rich(t.id),
            name: t.name,
            text: t.text,
            kind: TemplateKind::Rich,
        }));
    }
    let composed = compose_templates(&available, &selected, variables);
    if let Some(issue) = composed.issues.first() {
        // Don't echo template body fragments or user instruction text.
        return Err(match issue {
            TemplateIssue::UnresolvedVariable(_) => {
                "unresolved placeholder in rich template; use \\{{ to escape a literal opener"
                    .into()
            }
            _ => issue.to_string(),
        });
    }
    Ok(composed.text)
}

fn push_issue(issues: &mut Vec<TemplateIssue>, issue: TemplateIssue) {
    if !issues.contains(&issue) {
        issues.push(issue);
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct FinalInstructionState {
    text: String,
    custom: bool,
}

impl FinalInstructionState {
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn text_mut(&mut self) -> &mut String {
        &mut self.text
    }

    pub(crate) fn is_custom(&self) -> bool {
        self.custom
    }

    pub(crate) fn mark_custom(&mut self) {
        self.custom = true;
    }

    /// Template and variable changes update only template-driven text.
    pub(crate) fn sync_from_templates(&mut self, composed: &ComposedInstructions) -> bool {
        if self.custom || self.text == composed.text {
            return false;
        }
        self.text.clone_from(&composed.text);
        true
    }

    /// Explicit rebuild is the only operation that leaves custom mode.
    pub(crate) fn rebuild_from_templates(&mut self, composed: &ComposedInstructions) -> bool {
        let changed = self.custom || self.text != composed.text;
        self.custom = false;
        self.text.clone_from(&composed.text);
        changed
    }
}

pub(crate) fn template_matches_search(template: &TemplateDefinition, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty()
        || template.name.to_lowercase().contains(&query)
        || template.text.to_lowercase().contains(&query)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    fn variables() -> TemplateVariables {
        TemplateVariables {
            project_name: "synthetic-project".into(),
            primary_language: "Rust".into(),
            selected_file_count: 3,
            task_description: "fix the parser".into(),
            coding_constraints: "preserve the CLI".into(),
            output_requirements: "brief explanation".into(),
            project_instructions: "follow local conventions".into(),
            acceptance_criteria: "the regression test passes".into(),
            additional_instructions: "report changed files".into(),
        }
    }

    fn rich_template(id: &str, name: &str, text: &str) -> RichTemplate {
        RichTemplate {
            id: id.into(),
            name: name.into(),
            text: text.into(),
        }
    }

    fn definitions(
        legacy: &LegacyTemplateSet,
        rich: &RichTemplateStore,
    ) -> Vec<TemplateDefinition> {
        legacy
            .definitions()
            .into_iter()
            .chain(rich.definitions())
            .collect()
    }

    #[test]
    fn all_twelve_rich_builtins_are_available_in_their_documented_order() {
        let store = RichTemplateStore::default();
        let names: Vec<_> = store
            .templates()
            .iter()
            .map(|template| template.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "Feature implementation",
                "Bug diagnosis",
                "Code review",
                "Refactoring",
                "Performance analysis",
                "Test generation",
                "Explanation",
                "Documentation",
                "Feature discovery",
                "Security review",
                "Architecture analysis",
                "Compilation errors",
            ]
        );
        assert_eq!(store.templates().len(), 12);
    }

    #[test]
    fn composition_keeps_selected_order_and_legacy_text_literal_by_default() {
        let legacy = LegacyTemplateSet::from_presets(vec![PresetCommand {
            name: "Same name".into(),
            text: "legacy {{PROJECT_NAME}}".into(),
        }]);
        let legacy_id = TemplateId::Legacy(legacy.entries()[0].id);
        let rich = RichTemplateStore {
            templates: vec![rich_template(
                "rich-first",
                "Same name",
                "rich {{PROJECT_NAME}} for {{TASK_DESCRIPTION}}",
            )],
            ..RichTemplateStore::default()
        };
        let selected = vec![
            TemplateSelection {
                id: TemplateId::Rich("rich-first".into()),
                expand_legacy: false,
            },
            TemplateSelection {
                id: legacy_id,
                expand_legacy: false,
            },
        ];
        let composed = compose_templates(&definitions(&legacy, &rich), &selected, &variables());
        assert_eq!(
            composed.text,
            "rich synthetic-project for fix the parser\n\nlegacy {{PROJECT_NAME}}\n\n## Coding constraints\npreserve the CLI\n\n## Response format / output requirements\nbrief explanation\n\n## Project instructions\nfollow local conventions\n\n## Acceptance criteria\nthe regression test passes\n\n## Additional instructions\nreport changed files"
        );
        assert!(composed.issues.is_empty());
    }

    #[test]
    fn legacy_expansion_requires_an_explicit_per_selection_opt_in() {
        let legacy = LegacyTemplateSet::from_presets(vec![PresetCommand {
            name: "Literal".into(),
            text: "For {{PROJECT_NAME}}: {{TASK_DESCRIPTION}}".into(),
        }]);
        let definitions = legacy.definitions();
        let id = TemplateId::Legacy(legacy.entries()[0].id);
        let literal = compose_templates(
            &definitions,
            &[TemplateSelection {
                id: id.clone(),
                expand_legacy: false,
            }],
            &variables(),
        );
        assert!(literal
            .text
            .starts_with("For {{PROJECT_NAME}}: {{TASK_DESCRIPTION}}"));
        assert!(literal.issues.is_empty());

        let expanded = compose_templates(
            &definitions,
            &[TemplateSelection {
                id,
                expand_legacy: true,
            }],
            &variables(),
        );
        assert!(expanded
            .text
            .starts_with("For synthetic-project: fix the parser"));
        assert!(expanded.issues.is_empty());
    }

    #[test]
    fn substitution_is_plain_one_pass_and_supports_literal_escape_and_validation() {
        let input = r"literal \{{PROJECT_NAME}}; project {{PROJECT_NAME}}; user value {{TASK_DESCRIPTION}}; unknown {{SHELL}}; incomplete {{PRIMARY_LANGUAGE";
        let expanded = expand_template(input, &variables());
        assert_eq!(
            expanded.text,
            "literal {{PROJECT_NAME}}; project synthetic-project; user value fix the parser; unknown {{SHELL}}; incomplete {{PRIMARY_LANGUAGE"
        );
        assert_eq!(
            expanded.issues,
            vec![
                TemplateIssue::UnresolvedVariable("{{SHELL}}".into()),
                TemplateIssue::UnresolvedVariable(
                    "{{PRIMARY_LANGUAGE (missing closing `}}`)".into()
                ),
            ]
        );

        let mut values = variables();
        values.task_description = "{{PROJECT_NAME}}".into();
        let single_pass = expand_template("{{TASK_DESCRIPTION}}", &values);
        assert_eq!(single_pass.text, "{{PROJECT_NAME}}");
        assert!(single_pass.issues.is_empty());
    }

    #[test]
    fn duplicate_names_keep_distinct_stable_ids_and_requested_order() {
        let legacy = LegacyTemplateSet::from_presets(vec![]);
        let rich = RichTemplateStore {
            templates: vec![
                rich_template("first", "Duplicate", "first body"),
                rich_template("second", "Duplicate", "second body"),
            ],
            ..RichTemplateStore::default()
        };
        let selected = vec![
            TemplateSelection {
                id: TemplateId::Rich("second".into()),
                expand_legacy: false,
            },
            TemplateSelection {
                id: TemplateId::Rich("first".into()),
                expand_legacy: false,
            },
        ];
        let composed = compose_templates(
            &definitions(&legacy, &rich),
            &selected,
            &TemplateVariables::default(),
        );
        assert_eq!(composed.text, "second body\n\nfirst body");
        assert!(composed.issues.is_empty());
    }

    #[test]
    fn rename_delete_duplicate_and_reorder_keep_selection_bound_to_identity() -> io::Result<()> {
        let mut legacy = LegacyTemplateSet::from_presets(vec![
            PresetCommand {
                name: "Repeated".into(),
                text: "legacy one".into(),
            },
            PresetCommand {
                name: "Repeated".into(),
                text: "legacy two".into(),
            },
        ]);
        let first = legacy.entries()[0].id;
        let second = legacy.entries()[1].id;
        let mut selected = vec![];
        assert!(add_selection(&mut selected, TemplateId::Legacy(first)));
        assert!(add_selection(&mut selected, TemplateId::Legacy(second)));
        assert!(!add_selection(&mut selected, TemplateId::Legacy(first)));

        legacy.entries_mut()[0].command.name = "Renamed".into();
        assert!(legacy.remove(second));
        assert!(remove_selection(&mut selected, &TemplateId::Legacy(second)));
        assert_eq!(
            selected,
            vec![TemplateSelection {
                id: TemplateId::Legacy(first),
                expand_legacy: false,
            }]
        );
        assert_eq!(legacy.definitions()[0].id, TemplateId::Legacy(first));
        assert_eq!(legacy.definitions()[0].name, "Renamed");

        let copied = legacy.duplicate(first)?.expect("existing legacy template");
        assert_ne!(copied, TemplateId::Legacy(first));
        assert_eq!(legacy.entries().len(), 2);
        let mut order = vec![
            TemplateSelection {
                id: TemplateId::Legacy(first),
                expand_legacy: false,
            },
            TemplateSelection {
                id: copied.clone(),
                expand_legacy: false,
            },
        ];
        assert!(move_selection(&mut order, 0, 1));
        assert_eq!(order[0].id, copied);

        let mut rich = RichTemplateStore::default();
        let original_id = rich.templates()[0].id.clone();
        rich.get_mut(&original_id).unwrap().name = "Renamed built-in".into();
        let duplicate_id = rich
            .duplicate(&original_id)?
            .expect("existing rich template");
        let TemplateId::Rich(duplicate_id) = duplicate_id else {
            unreachable!()
        };
        assert_ne!(duplicate_id, original_id);
        assert!(rich.remove(&original_id));
        assert!(rich.get(&duplicate_id).is_some());
        Ok(())
    }

    #[test]
    fn custom_final_text_survives_template_and_variable_changes_until_explicit_rebuild() {
        let mut final_state = FinalInstructionState::default();
        let first = ComposedInstructions {
            text: "template version one".into(),
            issues: vec![],
        };
        assert!(final_state.sync_from_templates(&first));
        assert_eq!(final_state.text(), "template version one");

        final_state.text_mut().clear();
        final_state
            .text_mut()
            .push_str("user-edited final instructions");
        final_state.mark_custom();
        let changed = ComposedInstructions {
            text: "template version two with new variables".into(),
            issues: vec![],
        };
        assert!(!final_state.sync_from_templates(&changed));
        assert!(final_state.is_custom());
        assert_eq!(final_state.text(), "user-edited final instructions");

        assert!(final_state.rebuild_from_templates(&changed));
        assert!(!final_state.is_custom());
        assert_eq!(final_state.text(), changed.text);
    }

    #[test]
    fn template_search_matches_name_or_text_without_changing_selection() {
        let template = TemplateDefinition {
            id: TemplateId::Rich("searchable".into()),
            name: "Security review".into(),
            text: "Inspect path containment".into(),
            kind: TemplateKind::Rich,
        };
        assert!(template_matches_search(&template, "SECURITY"));
        assert!(template_matches_search(&template, "containment"));
        assert!(!template_matches_search(&template, "refactoring"));
        assert!(template_matches_search(&template, "  "));
    }

    #[test]
    fn rich_store_roundtrips_user_templates_and_preserves_corrupt_or_unsupported_files(
    ) -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("rich-templates-v1.json");
        let mut store = RichTemplateStore::default();
        let id = store.add()?;
        let TemplateId::Rich(id) = id else {
            unreachable!()
        };
        store.get_mut(&id).unwrap().name = "User template".into();
        store.get_mut(&id).unwrap().text = "{{TASK_DESCRIPTION}}".into();
        save_rich_templates_at(&path, &store)?;
        let loaded = load_rich_templates_at(&path);
        assert!(loaded.can_save);
        assert!(loaded.issue.is_none());
        assert_eq!(loaded.store.templates(), store.templates());
        assert_eq!(loaded.store.get(&id).unwrap().text, "{{TASK_DESCRIPTION}}");

        for invalid in [
            b"not json".as_slice(),
            br#"{"version":99,"next_user_id":1,"templates":[]}"#.as_slice(),
        ] {
            fs::write(&path, invalid)?;
            let loaded = load_rich_templates_at(&path);
            assert!(!loaded.can_save);
            assert!(loaded.issue.is_some());
            assert_eq!(loaded.store.templates().len(), 12);
            assert_eq!(fs::read(&path)?, invalid);
        }
        Ok(())
    }

    #[test]
    fn duplicate_rich_ids_and_failed_writes_do_not_replace_existing_data() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("rich-templates-v1.json");
        let mut store = RichTemplateStore::default();
        let duplicate_id = store.templates[0].id.clone();
        store.templates.push(rich_template(
            &duplicate_id,
            "Duplicate identity",
            "not saveable",
        ));
        assert!(save_rich_templates_at(&path, &store).is_err());
        assert!(!path.exists());

        let target_directory = temp.path().join("directory-target");
        fs::create_dir(&target_directory)?;
        fs::write(target_directory.join("sentinel"), "untouched")?;
        assert!(save_rich_templates_at(&target_directory, &RichTemplateStore::default()).is_err());
        assert_eq!(
            fs::read_to_string(target_directory.join("sentinel"))?,
            "untouched"
        );
        Ok(())
    }
}
