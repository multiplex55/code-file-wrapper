//! Headless delivery policy and reporting. Rendering and the commit point are
//! owned by the shared generation engine.
use crate::{
    catalog::Outcome,
    context::{Cancellation, Coverage, Progress, SelectionPolicy},
    context_adapter,
    context_cli::{Format, Report, ResolvedSettings},
    context_selection::{DestinationEvidence, Error as SelectionError},
    generation::{self, GenerationSummary, PackageDetail, TagGenerationRequest},
    publication::{self, DirectoryChain, PublishedArtifact},
    utils,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

const SAMPLE_LIMIT: usize = 32;

#[derive(Serialize)]
struct ResultReport {
    schema_version: u8,
    status: &'static str,
    complete: bool,
    published: bool,
    dry_run: Option<bool>,
    root: Option<String>,
    output_path: Option<String>,
    configuration: Value,
    counts: Value,
    selection: Value,
    warnings: Vec<String>,
    errors: Vec<String>,
    diagnostics: Value,
    secondary_actions: [ActionResult; 3],
}

#[derive(Serialize)]
struct ActionResult {
    action: &'static str,
    status: &'static str,
    error: Option<String>,
}

impl ResultReport {
    fn new() -> Self {
        Self {
            schema_version: 1,
            status: "failed",
            complete: false,
            published: false,
            dry_run: None,
            root: None,
            output_path: None,
            configuration: Value::Null,
            counts: Value::Null,
            selection: Value::Null,
            warnings: Vec::new(),
            errors: Vec::new(),
            diagnostics: Value::Null,
            secondary_actions: ["copy", "open", "reveal"].map(|action| ActionResult {
                action,
                status: "not_requested",
                error: None,
            }),
        }
    }

    fn fail(&mut self, code: i32, error: impl ToString) -> i32 {
        self.status = if code == 2 { "invalid" } else { "failed" };
        self.errors.push(error.to_string());
        code
    }

    fn finish(&mut self, complete: bool) -> i32 {
        self.complete = complete;
        let secondary_failed = self.secondary_actions.iter().any(|a| a.status == "failed");
        let (status, code) = if !complete {
            ("partial", 3)
        } else if secondary_failed {
            ("secondary_failed", 4)
        } else if self.published {
            ("saved", 0)
        } else {
            ("planned", 0)
        };
        self.status = status;
        code
    }

    fn emit(&self, mode: Report, verbose: bool) {
        for warning in &self.warnings {
            eprintln!("Warning: {warning}");
        }
        for error in &self.errors {
            eprintln!("Error: {error}");
        }
        for action in &self.secondary_actions {
            if let Some(error) = &action.error {
                eprintln!("{} failed: {error}", action.action);
            }
        }
        if verbose && !self.diagnostics.is_null() {
            eprintln!("Context diagnostics: {}", self.diagnostics);
        }
        match mode {
            Report::Json => println!(
                "{}",
                serde_json::to_string(&self).expect("serializable report")
            ),
            Report::Text => {
                if let Some(path) = &self.output_path {
                    println!(
                        "Context {} ({}): {path}",
                        self.status,
                        if self.published { "saved" } else { "not saved" },
                    );
                    if !self.counts.is_null() {
                        println!("Counts: {}", self.counts);
                    }
                    if verbose {
                        println!("Configuration: {}", self.configuration);
                        println!("Selection: {}", self.selection);
                    }
                }
            }
        }
    }
}

pub(crate) fn failure(mode: Report, code: i32, error: String) -> i32 {
    let mut report = ResultReport::new();
    report.fail(code, error);
    report.emit(mode, false);
    code
}

pub(crate) fn run(settings: &ResolvedSettings) -> i32 {
    let mut report = ResultReport::new();
    let cancel = Cancellation::default();
    let code = execute(settings, &cancel, &mut report, platform_action);
    report.emit(settings.options.report, settings.options.verbose);
    code
}

fn instruction_inputs(
    settings: &ResolvedSettings,
    selected: usize,
    language: Option<&str>,
) -> Result<(Vec<String>, String), String> {
    let o = &settings.options;
    let read = |path: &Path| {
        settings
            .inputs
            .iter()
            .find(|input| input.requested == path)
            .map(|input| input.text.clone())
            .ok_or_else(|| "missing validated instruction input".to_owned())
    };
    let join = |paths: &[std::path::PathBuf], text: Option<&str>| -> Result<String, String> {
        let mut texts = paths
            .iter()
            .map(|path| read(path))
            .collect::<Result<Vec<_>, _>>()?;
        texts.extend(text.map(str::to_owned));
        texts.retain(|text| !text.is_empty());
        Ok(texts.join("\n\n"))
    };
    let variables = crate::instruction_templates::TemplateVariables {
        project_name: settings
            .root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Unknown project")
            .into(),
        primary_language: language.unwrap_or("Unknown language").into(),
        selected_file_count: selected,
        task_description: join(o.task_file.as_slice(), o.task.as_deref())?,
        coding_constraints: join(o.constraints_file.as_slice(), o.constraints.as_deref())?,
        output_requirements: join(
            o.response_requirements_file.as_slice(),
            o.response_requirements.as_deref(),
        )?,
        project_instructions: join(o.project_instructions_file.as_slice(), None)?,
        acceptance_criteria: join(o.acceptance_file.as_slice(), o.acceptance.as_deref())?,
        additional_instructions: join(&o.additional_file, o.additional.as_deref())?,
    };
    let overview = o
        .overview_file
        .iter()
        .map(|p| read(p))
        .collect::<Result<Vec<_>, _>>()?;
    let instructions =
        crate::instruction_templates::compose_headless(&settings.presets, &o.template, &variables)?;
    Ok((overview, instructions))
}

fn execute(
    settings: &ResolvedSettings,
    cancel: &Cancellation,
    report: &mut ResultReport,
    mut action: impl FnMut(&str, &PublishedArtifact, &Cancellation) -> io::Result<()>,
) -> i32 {
    let o = &settings.options;
    report.dry_run = Some(o.dry_run);
    report.root = Some(settings.root.to_string_lossy().into_owned());
    report.output_path = Some(settings.output.path.to_string_lossy().into_owned());
    report.configuration = json!({
        "config_path": settings.config_path.as_deref().map(Path::to_string_lossy),
        "format": o.format, "overwrite": o.overwrite, "allow_partial": o.allow_partial,
        "select": o.select, "recursive": o.recursive, "respect_gitignore": o.respect_gitignore,
        "smart_exclusions": o.smart_exclusions, "detail": o.detail, "summary": o.summary,
        "duplicates": o.duplicates, "line_numbers": o.line_numbers, "search_mode": o.search_mode,
        "search_action": o.search_action, "search_scope": o.search_scope, "search_coverage": o.search_coverage,
        "auxiliary_inputs": settings.inputs.len(),
    });
    for (result, requested) in report
        .secondary_actions
        .iter_mut()
        .zip([o.copy, o.open, o.reveal])
    {
        if requested {
            result.status = "not_run";
        }
    }
    if !o.dry_run && o.format != Format::Tagged {
        return report.fail(
            2,
            "ai-text publication is not yet available; use explicit --format tagged (no fallback)",
        );
    }
    if o.open
        && !settings
            .output
            .path
            .extension()
            .is_some_and(|ext| ext.as_encoded_bytes().eq_ignore_ascii_case(b"txt"))
    {
        return report.fail(
            2,
            "--open requires a .txt output (no executable or association extensions)",
        );
    }
    if !o.quiet {
        eprintln!("Resolving context selection...");
    }
    let prepared = match context_adapter::resolve(settings, cancel) {
        Ok(value) => value,
        Err(SelectionError::Validation(error)) => return report.fail(2, error),
        Err(SelectionError::Operational(error)) => return report.fail(1, error),
    };
    let context_adapter::PreparedContext {
        baseline,
        selection,
        package,
        search,
    } = prepared;
    let SelectionPolicy::Explicit {
        files,
        default_detail,
        ..
    } = &selection
    else {
        unreachable!("context adapter produces an explicit selection")
    };
    let mut full = 0;
    let mut excerpts = 0;
    let mut selected_sample = Vec::new();
    for f in files {
        let coverage = match &f.coverage {
            Coverage::Full => {
                full += 1;
                "full"
            }
            Coverage::Excerpts { .. } => {
                excerpts += 1;
                "excerpts"
            }
        };
        if selected_sample.len() < SAMPLE_LIMIT {
            selected_sample.push(json!({
                "path": f.key.as_path().to_string_lossy(),
                "coverage": coverage,
                "detail": f.detail.unwrap_or(*default_detail).label(),
            }));
        }
    }
    let catalog_complete = baseline.outcome == Outcome::Complete;
    report.counts = json!({
        "observed": baseline.counts.observed, "admitted": baseline.counts.admitted_files,
        "pruned": baseline.counts.pruned_directories, "unreadable": baseline.counts.unreadable,
        "catalog_diagnostics": baseline.counts.diagnostics,
        "excluded": baseline.entries.values().filter(|e| e.state == crate::catalog::EntryState::Excluded).count(),
        "selected": files.len(), "written": null, "aliases": null, "render_skips": null,
        "package_bytes": null,
    });
    report.selection = json!({
        "catalog_complete": catalog_complete, "search_complete": search.complete,
        "final_coverage": {"full": full, "excerpts": excerpts},
        "sample": selected_sample, "sample_omitted": files.len().saturating_sub(SAMPLE_LIMIT),
        "unmatched_globs": baseline.unmatched_globs.len(),
        "destination": match baseline.destination {
            DestinationEvidence::Absent => "absent",
            DestinationEvidence::ExistingWrapper => "verified_wrapper",
            DestinationEvidence::ExistingExternalOrdinary => "external_replacement",
        },
        "verification": "plan_only",
    });
    if !baseline.unmatched_globs.is_empty() {
        report.warnings.push(format!(
            "{} include glob(s) matched no admitted files.",
            baseline.unmatched_globs.len()
        ));
    }
    let catalog_sample = baseline
        .diagnostics
        .iter()
        .take(SAMPLE_LIMIT)
        .map(|d| {
            json!({
                "path": d.key.as_ref().map(|key| key.as_path().to_string_lossy()),
                "operation": d.operation, "kind": format!("{:?}", d.error),
            })
        })
        .collect::<Vec<_>>();
    let search_sample = search
        .queries
        .iter()
        .flat_map(|query| {
            query.results.diagnostics.iter().map(move |d| {
                json!({
                    "query": query.ordinal, "path": d.key.as_path().to_string_lossy(),
                    "reason": format!("{:?}", d.reason),
                })
            })
        })
        .take(SAMPLE_LIMIT)
        .collect::<Vec<_>>();
    report.diagnostics = json!({
        "catalog_sample_omitted": baseline.counts.diagnostics.saturating_sub(catalog_sample.len()),
        "catalog": catalog_sample,
        "search": search_sample,
        "search_queries": search.queries.iter().map(|q| json!({
            "ordinal": q.ordinal, "candidates": q.candidate_count,
            "examined": q.results.progress.examined, "matches": q.results.rows.len(),
            "skipped": q.results.progress.skipped,
        })).collect::<Vec<_>>(),
        "search_skipped": search.skipped,
        "search_caps": {"candidates": search.candidates_capped, "bytes": search.total_bytes_capped, "rows": search.result_rows_capped},
    });
    if files.is_empty() {
        return report.fail(1, "selection has no matching files");
    }
    let mut search_revisions = std::collections::BTreeMap::new();
    for hit in search.queries.iter().flat_map(|query| &query.results.rows) {
        if let Some(digest) = hit.fingerprint {
            if search_revisions
                .insert(hit.key.clone(), digest)
                .is_some_and(|prior| prior != digest)
            {
                return report.fail(
                    1,
                    format!(
                        "search source {:?} changed between queries",
                        hit.key.as_path()
                    ),
                );
            }
        }
    }
    let plan_complete = catalog_complete && search.complete;
    if !plan_complete {
        report.warnings.push(
            "Discovery or search was incomplete; not all candidate files were available.".into(),
        );
        if !o.allow_partial {
            return report.fail(
                1,
                "strict mode rejects incomplete discovery or search before publication",
            );
        }
    }
    let validate_live = || check_live(settings, &baseline.controls, cancel);
    let (overview, instructions) = match instruction_inputs(
        settings,
        files.len(),
        package
            .facts
            .detection
            .languages
            .first()
            .map(|language| language.label()),
    ) {
        Ok(inputs) => inputs,
        Err(error) => return report.fail(2, error),
    };
    if o.dry_run {
        report.warnings.push("Plan only: selected bodies, representations, duplicates and output bytes are not verified by rendering.".into());
        if o.format == Format::AiText {
            report
                .warnings
                .push("The requested ai-text format cannot yet be published.".into());
        }
        if let Err(error) = validate_live()
            .and_then(|()| baseline.publication.check(cancel))
            .and_then(|()| cancel.check())
        {
            return report.fail(1, error);
        }
        return report.finish(plan_complete);
    }
    let request = TagGenerationRequest {
        root_dir: settings.root.clone(),
        output_path: settings.output.requested.clone(),
        selection,
        additional_commands: String::new(),
        preset_texts: Vec::new(),
        composed_instructions: Some(instructions),
        copy_to_clipboard: false,
        open_after: false,
    };
    let mut plan = match generation::prepare_headless_plan(
        &request,
        cancel,
        baseline.root.identity,
        package,
        baseline.publication,
        baseline.entries,
        search_revisions,
    ) {
        Ok(plan) => plan,
        Err(error) => return report.fail(1, error),
    };
    if o.format == Format::AiText {
        if let Err(error) = plan.use_ai_text(crate::ai_text::Options {
            overview,
            plan_complete,
        }) {
            return report.fail(2, error);
        }
    }
    let mut render_complete = true;
    let mut previous_phase = None;
    let result = generation::publish_headless_plan(
        plan,
        cancel,
        |progress| {
            let phase = match progress {
                Progress::Planning { .. } => "Planning",
                Progress::Analyzing { .. } => "Analyzing",
                Progress::Rendering { .. } => "Rendering",
                Progress::Publishing => "Verifying publication",
            };
            if !o.quiet && previous_phase != Some(phase) {
                eprintln!("{phase} context...");
            }
            previous_phase = Some(phase);
        },
        |detail, counts| {
            render_complete = detail.skips.is_empty()
                && counts.files_skipped == 0
                && !detail.manifest_evidence_capped
                && detail.incomplete_manifests == 0;
            report_render(report, detail);
            if !render_complete {
                report.warnings.push(
                    "Rendering omitted selected bodies or capped/unavailable manifest evidence."
                        .into(),
                );
                if !o.allow_partial {
                    return Err(io::Error::other(
                        "strict mode rejects incomplete rendering before publication",
                    ));
                }
            }
            Ok(())
        },
        validate_live,
    );
    let GenerationSummary {
        published_artifact,
        detail,
        counts,
        ..
    } = match result {
        Ok(result) => result,
        Err(error) => {
            return report.fail(
                if generation::invalid_duplicate_preference(&error) {
                    2
                } else {
                    1
                },
                error,
            )
        }
    };
    report.published = true;
    report.selection["verification"] = json!("rendered_and_published");
    report.counts["written"] = json!(counts.files_written);
    let path_only = detail
        .files
        .values()
        .filter(|stats| stats.actual == crate::context::Detail::PathOnly)
        .count();
    report.counts["path_only"] = json!(path_only);
    report.counts["written_bodies"] = json!(counts.files_written.saturating_sub(path_only));
    report.counts["package_bytes"] = json!(detail.package_bytes);
    for result in report
        .secondary_actions
        .iter_mut()
        .filter(|r| r.status == "not_run")
    {
        let outcome = published_artifact
            .as_ref()
            .ok_or_else(|| io::Error::other("published artifact identity is unavailable"))
            .and_then(|artifact| action(result.action, artifact, cancel));
        match outcome {
            Ok(()) => result.status = "succeeded",
            Err(error) => {
                result.status = "failed";
                result.error = Some(error.to_string());
            }
        }
    }
    report.finish(plan_complete && render_complete)
}

fn report_render(report: &mut ResultReport, detail: &PackageDetail) {
    report.selection["verification"] = json!("rendered_not_published");
    report.counts["aliases"] = json!(detail.aliases.len());
    report.counts["render_skips"] = json!(detail.skips.len());
    report.counts["source_bytes_before"] = json!(detail.before.bytes);
    report.counts["source_bytes_after"] = json!(detail.after.bytes);
    report.counts["overhead_bytes"] = json!(detail.overhead_bytes);
    report.counts["source_lines_before"] = json!(detail.before.lines);
    report.counts["source_lines_after"] = json!(detail.after.lines);
    report.diagnostics["manifest_evidence_capped"] = json!(detail.manifest_evidence_capped);
    report.diagnostics["incomplete_manifests"] = json!(detail.incomplete_manifests);
    report.diagnostics["render_skips"] = json!(detail
        .skips
        .iter()
        .take(SAMPLE_LIMIT)
        .map(|(key, reason)| { json!({"path": key.as_path().to_string_lossy(), "reason": reason}) })
        .collect::<Vec<_>>());
    report.diagnostics["aliases"] = json!(detail.aliases.iter().take(SAMPLE_LIMIT).map(|(key, target)| {
        json!({"path": key.as_path().to_string_lossy(), "target": target.as_path().to_string_lossy()})
    }).collect::<Vec<_>>());
    report.diagnostics["render_skips_omitted"] =
        json!(detail.skips.len().saturating_sub(SAMPLE_LIMIT));
    report.diagnostics["aliases_omitted"] =
        json!(detail.aliases.len().saturating_sub(SAMPLE_LIMIT));
    report.selection["rendered_sample"] =
        json!(detail.files.iter().take(SAMPLE_LIMIT).map(|(key, stats)| {
        json!({"path": key.as_path().to_string_lossy(), "requested": stats.requested.label(),
            "actual": stats.actual.label(), "fallback": stats.fallback,
            "source_bytes": stats.after.bytes, "source_lines": stats.after.lines})
    }).collect::<Vec<_>>());
    report.counts["detail_fallbacks"] = json!(detail
        .files
        .values()
        .filter(|s| s.fallback.is_some())
        .count());
}

pub(crate) fn check_live(
    settings: &ResolvedSettings,
    controls: &crate::catalog::IgnoreControls,
    cancel: &Cancellation,
) -> io::Result<()> {
    for input in &settings.inputs {
        cancel.check()?;
        input.parent.check()?;
        let parent = DirectoryChain::capture(input.requested.parent().expect("absolute input"))?;
        let mut file = publication::open_file(&input.canonical)?;
        if parent.leaf() != input.parent.leaf()
            || publication::inspect(&file)? != input.stamp
            || publication::fingerprint_checked(
                &mut (&mut file).take(input.stamp.size + 1),
                cancel,
                None,
            )? != input.fingerprint
            || publication::inspect(&file)? != input.stamp
            || publication::inspect(&publication::open_file(&input.requested)?)? != input.stamp
            || publication::inspect(&publication::open_file(&input.canonical)?)? != input.stamp
        {
            return Err(io::Error::other(format!(
                "auxiliary input {:?} changed; retry",
                input.requested
            )));
        }
        parent.check()?;
    }
    for store in &settings.absent_stores {
        cancel.check()?;
        if !fs::symlink_metadata(store).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            return Err(io::Error::other(format!(
                "referenced store {store:?} is no longer absent; retry"
            )));
        }
    }
    controls.check(&settings.root, &settings.root_chain, cancel)?;
    settings.root_chain.check()?;
    let root = settings.options.dir.as_deref().expect("resolved root");
    if DirectoryChain::capture(root)?.leaf() != settings.root_chain.leaf() {
        return Err(io::Error::other("requested project root changed; retry"));
    }
    cancel.check()
}

fn platform_action(
    name: &str,
    artifact: &PublishedArtifact,
    cancel: &Cancellation,
) -> io::Result<()> {
    match name {
        "copy" => utils::copy_artifact_to_clipboard(
            &artifact.path,
            utils::ArtifactClipboardKind::Contents,
            Some(artifact),
            cancel,
        ),
        "open" => utils::open_published_artifact(artifact, cancel),
        "reveal" => match utils::reveal_published_artifact(artifact, cancel)? {
            utils::RevealOutcome::OpenedFolder {
                selection_error: Some(error),
                ..
            } => Err(io::Error::other(error)),
            _ => Ok(()),
        },
        _ => unreachable!("defined secondary action"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_cli::tests::resolved;

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("project")).unwrap();
        fs::write(dir.path().join("project/keep.rs"), "fn keep() {}\n").unwrap();
        dir
    }

    #[test]
    fn instruction_and_overview_snapshots_are_fresh_and_independent() {
        let dir = fixture();
        let root = dir.path();
        fs::write(root.join("overview.txt"), "overview π\r\n").unwrap();
        fs::write(root.join("task.txt"), "first task").unwrap();
        fs::write(root.join("recipe.toml"),
            "version = 1\ndir = 'project'\noverview_file = ['overview.txt']\ntask_file = 'task.txt'\ntask = 'inline {{PROJECT_NAME}}'\ntemplate = ['builtin-bug-diagnosis', 'Explanation']\n").unwrap();
        let resolve = || crate::context_cli::tests::resolved(&["--config", "recipe.toml"], root);
        let first = resolve();
        let (overview, instructions) = instruction_inputs(&first, 2, Some("Rust")).unwrap();
        assert_eq!(overview, ["overview π\r\n"]);
        assert!(instructions.starts_with(
            "Diagnose the reported problem in project from the supplied 2 selected file entries."
        ));
        assert!(instructions.contains("\n\nExplain the supplied project code"));
        assert!(instructions.ends_with("## Primary task\nfirst task\n\ninline {{PROJECT_NAME}}"));
        assert!(!instructions.contains("overview"));
        fs::write(root.join("overview.txt"), "new overview").unwrap();
        fs::write(root.join("task.txt"), "second task").unwrap();
        let second = resolve();
        let (overview, instructions) = instruction_inputs(&second, 2, Some("Rust")).unwrap();
        assert_eq!(overview, ["new overview"]);
        assert!(instructions.contains("second task") && !instructions.contains("first task"));
        assert_eq!(instructions.matches("inline").count(), 1);
    }

    #[test]
    fn tagged_instructions_preserve_literal_preset_order() {
        let dir = fixture();
        let root = dir.path();
        fs::write(
            root.join("presets.json"),
            r#"[{"name":"First","text":"literal {{TASK_DESCRIPTION}}"},{"name":"Second","text":"second preset"}]"#,
        ).unwrap();
        fs::write(root.join("task.txt"), "file task").unwrap();
        let settings = recipe(
            root,
            &[
                "--preset",
                "Second",
                "--preset",
                "First",
                "--task-file",
                "task.txt",
                "--task",
                "inline task",
                "--output",
                "result.txt",
            ],
        );
        let (code, report) = deliver(&settings);
        assert_eq!(code, 0, "{:?}", report.errors);
        let bytes = fs::read_to_string(root.join("result.txt")).unwrap();
        assert!(bytes.starts_with("<keep.rs>\nfn keep() {}\n\n</keep.rs>\n\n"));
        assert!(bytes.ends_with("\n[Additional Commands]\n\nsecond preset\n\nliteral {{TASK_DESCRIPTION}}\n\n## Primary task\nfile task\n\ninline task\n\n\n"));
    }

    fn recipe(root: &Path, extra: &[&str]) -> Box<ResolvedSettings> {
        let mut args = vec![
            "--dir", "project", "--format", "tagged", "--quiet", "--select", "all",
        ];
        if !extra.contains(&"--output") {
            args.extend(["--output", "output.txt"]);
        }
        args.extend(extra);
        resolved(&args, root)
    }

    fn deliver(settings: &ResolvedSettings) -> (i32, ResultReport) {
        let mut report = ResultReport::new();
        let code = execute(
            settings,
            &Cancellation::default(),
            &mut report,
            |_, _, _| panic!("post-action was not requested"),
        );
        (code, report)
    }

    #[test]
    fn overwrite_matrix_and_repeat_bytes() {
        let dir = fixture();
        let root = dir.path();
        for output in ["output.txt", "project/output.txt"] {
            let output_path = root.join(output);
            let settings = || recipe(root, &["--output", output]);
            assert_eq!(deliver(&settings()).0, 0, "{output}");
            let original = fs::read(&output_path).unwrap();
            assert!(crate::file_ops::replaceable_wrapper(&original));
            assert_eq!(deliver(&settings()).0, 0, "{output}");
            assert_eq!(fs::read(&output_path).unwrap(), original);
            fs::write(&output_path, b"<plain ordinary text").unwrap();
            assert_eq!(deliver(&settings()).0, 2);
            let (code, report) = deliver(&recipe(
                root,
                &["--output", output, "--overwrite", "external"],
            ));
            if output.starts_with("project/") {
                assert_eq!(code, 2);
                assert_eq!(fs::read(&output_path).unwrap(), b"<plain ordinary text");
            } else {
                assert_eq!(code, 0, "{:?}", report.errors);
                assert_eq!(fs::read(&output_path).unwrap(), original);
            }
        }
        let new = recipe(root, &["--output", "new.txt", "--overwrite", "never"]);
        assert_eq!(deliver(&new).0, 0);
    }

    #[test]
    fn external_replacement_cannot_override_reserved_output_names() {
        let dir = fixture();
        let root = dir.path();
        for output in [".gitignore", ".env", ".CFW-EXPORT-fixture"] {
            let path = root.join(output);
            fs::write(&path, "synthetic existing file").unwrap();
            let (code, report) = deliver(&recipe(
                root,
                &[
                    "--output",
                    output,
                    "--overwrite",
                    "external",
                    "--allow-partial",
                ],
            ));
            assert_eq!(code, 2, "{:?}", report.errors);
            assert!(!report.published);
            assert_eq!(fs::read_to_string(path).unwrap(), "synthetic existing file");
        }
    }

    #[test]
    fn strict_render_failure_preserves_previous_output_and_partial_is_distinct() {
        let dir = fixture();
        let root = dir.path();
        assert_eq!(deliver(&recipe(root, &[])).0, 0);
        let previous = fs::read(root.join("output.txt")).unwrap();
        fs::write(root.join("project/binary.rs"), b"\x00NOT A SOURCE BODY").unwrap();
        fs::write(root.join("project/invalid.rs"), b"\xFF").unwrap();
        let (code, rejected) = deliver(&recipe(root, &[]));
        assert_eq!(code, 1);
        assert!(!rejected.published);
        assert_eq!(rejected.counts["render_skips"], 2);
        assert_eq!(fs::read(root.join("output.txt")).unwrap(), previous);
        let (code, accepted) = deliver(&recipe(root, &["--allow-partial"]));
        assert_eq!(code, 3);
        assert!(accepted.published);
        assert!(!accepted.complete);
        assert_eq!(accepted.counts["written_bodies"], 1);
        let saved = fs::read_to_string(root.join("output.txt")).unwrap();
        assert!(!saved.contains("NOT A SOURCE BODY"));
        assert_eq!(
            root.read_dir().unwrap().count(),
            2,
            "temporary artifact leaked"
        );
    }

    #[test]
    fn failed_ignore_control_never_admits_descendants_in_partial_plan_or_save() {
        for unsafe_control in [true, false] {
            let dir = fixture();
            let root = dir.path();
            let scoped = root.join("project/scoped");
            fs::create_dir(&scoped).unwrap();
            let ignore = scoped.join(".gitignore");
            if unsafe_control {
                fs::create_dir(&ignore).unwrap();
            } else {
                fs::write(&ignore, b"\xFF").unwrap();
            }
            fs::write(scoped.join("private.rs"), "fn synthetic_private_body() {}").unwrap();
            assert_eq!(deliver(&recipe(root, &[])).0, 1);
            assert!(!root.join("output.txt").exists());
            let (code, plan) = deliver(&recipe(root, &["--allow-partial", "--dry-run"]));
            assert_eq!(code, 3);
            assert!(!plan.published);
            assert_eq!(plan.counts["selected"], 1);
            assert!(!root.join("output.txt").exists());
            let (code, saved) = deliver(&recipe(root, &["--allow-partial"]));
            assert_eq!(code, 3);
            assert!(saved.published);
            let output = fs::read_to_string(root.join("output.txt")).unwrap();
            assert!(!output.contains("private.rs"));
            assert!(!output.contains("synthetic_private_body"));
        }
    }

    #[test]
    fn active_utf8_bom_ignore_rule_does_not_expose_ignored_content() {
        let dir = fixture();
        let root = dir.path();
        fs::write(root.join("project/.gitignore"), "\u{feff}private.rs\n").unwrap();
        fs::write(
            root.join("project/private.rs"),
            "fn synthetic_private_body() {}",
        )
        .unwrap();
        let (code, report) = deliver(&recipe(root, &[]));
        assert_eq!(code, 0, "{:?}", report.errors);
        assert_eq!(report.counts["written"], 2);
        let output = fs::read_to_string(root.join("output.txt")).unwrap();
        assert!(!output.contains("<private.rs>"));
        assert!(!output.contains("synthetic_private_body"));
    }

    #[test]
    fn incomplete_detailed_manifest_evidence_is_not_a_full_success() {
        let dir = fixture();
        let root = dir.path();
        assert_eq!(deliver(&recipe(root, &[])).0, 0);
        let previous = fs::read(root.join("output.txt")).unwrap();
        fs::write(root.join("project/package.json"), "{ invalid fixture!").unwrap();
        let (code, report) = deliver(&recipe(root, &["--summary", "detailed"]));
        assert_eq!(code, 1, "{:?}", report.errors);
        assert_eq!(report.diagnostics["incomplete_manifests"], 1);
        assert_eq!(fs::read(root.join("output.txt")).unwrap(), previous);
        let (code, report) = deliver(&recipe(root, &["--summary", "detailed", "--allow-partial"]));
        assert_eq!(code, 3, "{:?}", report.errors);
        assert!(report.published);
        assert!(fs::read_to_string(root.join("output.txt"))
            .unwrap()
            .contains("Dependency declarations unavailable"));
    }

    #[test]
    fn secondary_failure_does_not_erase_commit_and_partial_takes_precedence() {
        let dir = fixture();
        let root = dir.path();
        for partial in [false, true] {
            if partial {
                fs::write(root.join("project/bad.rs"), [0xFF]).unwrap();
            }
            let settings = recipe(root, &["--allow-partial", "--copy", "--open", "--reveal"]);
            let mut report = ResultReport::new();
            let mut ran = Vec::new();
            let code = execute(
                &settings,
                &Cancellation::default(),
                &mut report,
                |name, artifact, _| {
                    assert_eq!(fs::metadata(&artifact.path).unwrap().len(), artifact.size);
                    ran.push(name.to_owned());
                    Err(io::Error::other("synthetic post-action failure"))
                },
            );
            assert_eq!(code, if partial { 3 } else { 4 });
            assert!(report.published);
            assert_eq!(report.complete, !partial);
            assert_eq!(ran, ["copy", "open", "reveal"]);
            assert!(report
                .secondary_actions
                .iter()
                .all(|a| a.status == "failed"));
        }
    }

    #[test]
    fn changed_recipe_and_new_ignore_control_invalidate_live_validation() {
        let dir = fixture();
        let root = dir.path();
        let config = root.join("recipe.toml");
        let text = "version=1\n# fixture A\n";
        fs::write(&config, text).unwrap();
        let settings = recipe(root, &["--config", "recipe.toml"]);
        let cancel = Cancellation::default();
        let prepared = context_adapter::resolve(&settings, &cancel).unwrap();
        check_live(&settings, &prepared.baseline.controls, &cancel).unwrap();
        fs::write(root.join("project/.gitignore"), "keep.rs\n").unwrap();
        assert!(check_live(&settings, &prepared.baseline.controls, &cancel)
            .unwrap_err()
            .to_string()
            .contains("Git ignore control"));
        fs::remove_file(root.join("project/.gitignore")).unwrap();
        let modified = fs::metadata(&config).unwrap().modified().unwrap();
        fs::write(&config, text.replace('A', "B")).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&config)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert!(check_live(&settings, &prepared.baseline.controls, &cancel)
            .unwrap_err()
            .to_string()
            .contains("auxiliary input"));
        assert!(!root.join("output.txt").exists());
    }
}
