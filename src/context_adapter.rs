//! Headless CLI search and representation mapping.
//!
//! This adapter consumes the catalog-backed baseline and the shared search
//! engine, then produces the same explicit selection and package options used
//! by the generation engine. It deliberately does not render or publish.

use crate::{
    catalog::{Entry, EntryKind, EntryState, Outcome},
    catalog_policy::{headless_matcher, Reason},
    context::{Cancellation, Coverage, Detail, RelativeKey, Selection, SelectionPolicy},
    context_cli::{
        self, DetailMode, Duplicates, ResolvedSettings, SearchAction, SearchCoverage, SearchScope,
        Summary,
    },
    context_selection::{self, Baseline, Error},
    generation::PackageOptions,
    project_summary::{CatalogFacts, Mode as SummaryMode},
    search::{self, Limits, Query, Revision, Scope, Types},
    source_span,
};
use ignore::gitignore::Gitignore;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::Path,
    sync::Arc,
};

pub(crate) struct PreparedContext {
    pub baseline: Baseline,
    /// Ready to pass to `TagGenerationRequest::selection`.
    pub selection: SelectionPolicy,
    pub package: PackageOptions,
    pub search: SearchStatus,
}

/// Search completeness is independent of catalog completeness and package
/// rendering skips. Each query retains the shared engine's bounded diagnostics.
#[derive(Debug)]
pub(crate) struct SearchStatus {
    pub requested: bool,
    pub complete: bool,
    pub candidates_capped: bool,
    pub total_bytes_capped: bool,
    pub result_rows_capped: bool,
    pub skipped: usize,
    pub queries: Vec<QueryStatus>,
}

impl Default for SearchStatus {
    fn default() -> Self {
        Self {
            requested: false,
            complete: true,
            candidates_capped: false,
            total_bytes_capped: false,
            result_rows_capped: false,
            skipped: 0,
            queries: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct QueryStatus {
    /// One-based ordinal in the recipe; query text is intentionally not copied.
    pub ordinal: usize,
    pub candidate_count: usize,
    pub results: search::Results,
}

/// Resolve discovery, search and representation settings without constructing
/// GUI state or publishing output.
pub(crate) fn resolve(
    settings: &ResolvedSettings,
    cancel: &Cancellation,
) -> Result<PreparedContext, Error> {
    let baseline = context_selection::resolve(settings, cancel)?;
    prepare(settings, baseline, cancel)
}

fn prepare(
    settings: &ResolvedSettings,
    baseline: Baseline,
    cancel: &Cancellation,
) -> Result<PreparedContext, Error> {
    cancel
        .check()
        .map_err(|error| Error::Operational(error.to_string()))?;
    if settings.queries.len() > context_cli::MAX_SEARCH_QUERIES {
        return Err(Error::Validation(format!(
            "at most {} --search queries are supported per invocation",
            context_cli::MAX_SEARCH_QUERIES
        )));
    }

    if let Some(subtree) = &settings.search_subtree {
        validate_subtree(&baseline, subtree)?;
    }
    let (detail_matcher, detail_modes) = detail_rules(&baseline.root.path, settings)?;
    validate_excerpt_compatibility(settings)?;

    let baseline_selected: BTreeSet<_> = baseline
        .selection
        .iter()
        .map(|selection| selection.key.clone())
        .collect();
    let (hits, search) = search_hits(settings, &baseline, &baseline_selected, cancel)?;
    reject_source_mutations(&search)?;
    let mut selected: BTreeMap<RelativeKey, Selection> = baseline
        .selection
        .iter()
        .cloned()
        .map(|selection| (selection.key.clone(), selection))
        .collect();

    if search.requested {
        match settings.options.search_action {
            SearchAction::Add => {
                for (key, coverage) in hits {
                    match selected.get_mut(&key) {
                        Some(existing) => {
                            existing.coverage = union_coverage(&existing.coverage, &coverage)?;
                        }
                        None => {
                            selected.insert(
                                key.clone(),
                                Selection {
                                    key,
                                    coverage,
                                    detail: None,
                                },
                            );
                        }
                    }
                }
            }
            SearchAction::Replace => {
                selected = hits
                    .into_iter()
                    .map(|(key, coverage)| {
                        (
                            key.clone(),
                            Selection {
                                key,
                                coverage,
                                detail: None,
                            },
                        )
                    })
                    .collect();
            }
            SearchAction::Intersect => {
                selected.retain(|key, _| hits.contains_key(key));
                for (key, selection) in &mut selected {
                    let coverage = hits.get(key).expect("retained hit");
                    selection.coverage = intersect_coverage(&selection.coverage, coverage)?;
                }
            }
        }
    }

    for selection in selected.values_mut() {
        selection.detail = matching_detail(
            detail_matcher.as_ref(),
            &detail_modes,
            &baseline.root.path,
            &selection.key,
        )?;
    }

    let selected_keys: BTreeSet<_> = selected.keys().cloned().collect();
    if let Some(preferred) = settings
        .duplicate_prefer
        .iter()
        .find(|preferred| !selected_keys.contains(*preferred))
    {
        return Err(Error::Validation(format!(
            "--duplicate-prefer {} must refer to a file selected by the resolved search and selection",
            preferred.as_path().display()
        )));
    }

    let mode = summary_mode(settings.options.summary);
    let package = PackageOptions {
        ai_text_plan_complete: None,
        mode,
        facts: Arc::new(CatalogFacts {
            rows: if matches!(mode, SummaryMode::Standard | SummaryMode::Detailed) {
                // A just-created in-project destination must not appear in
                // the next package's inventory (or perturb its bytes).
                baseline
                    .entries
                    .values()
                    .filter(|row| row.reason != Reason::Artifact)
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            },
            detection: baseline.detection.clone(),
        }),
        detect_duplicates: settings.options.duplicates != Duplicates::Off,
        omit_duplicates: settings.options.duplicates == Duplicates::Omit,
        representatives: settings.duplicate_prefer.iter().cloned().collect(),
        require_representative_equivalence: true,
    };
    let selection = SelectionPolicy::Explicit {
        files: selected.into_values().collect(),
        default_detail: detail_mode(settings.options.detail),
        annotate_original_lines: settings.options.line_numbers,
    };

    Ok(PreparedContext {
        baseline,
        selection,
        package,
        search,
    })
}

fn validate_subtree(baseline: &Baseline, key: &RelativeKey) -> Result<(), Error> {
    let Some(entry) = baseline.entries.get(key) else {
        return Err(if baseline.outcome == Outcome::Partial {
            Error::Operational(format!(
                "search subtree {:?} was not discovered because project discovery was incomplete",
                key.as_path()
            ))
        } else {
            Error::Validation(format!(
                "search subtree {:?} was not discovered; choose an existing directory under --dir",
                key.as_path()
            ))
        });
    };
    match (entry.kind, entry.state) {
        (EntryKind::Directory, EntryState::Admitted | EntryState::Pruned | EntryState::Unreadable) => {
            Ok(())
        }
        (EntryKind::Directory, EntryState::Excluded) => Err(Error::Validation(format!(
            "search subtree {:?} is excluded; change the applicable exclusion or choose another directory",
            key.as_path()
        ))),
        _ => Err(Error::Validation(format!(
            "search subtree {:?} must name a discovered directory",
            key.as_path()
        ))),
    }
}

fn detail_rules(
    root: &Path,
    settings: &ResolvedSettings,
) -> Result<(Option<Gitignore>, BTreeMap<String, Detail>), Error> {
    if settings.options.detail_rule.is_empty() {
        return Ok((None, BTreeMap::new()));
    }
    let matcher = headless_matcher(
        root,
        settings
            .options
            .detail_rule
            .iter()
            .map(|rule| rule.glob.as_str()),
    )
    .map_err(|error| Error::Validation(format!("invalid detail rule: {error}")))?;
    let modes = settings
        .options
        .detail_rule
        .iter()
        .map(|rule| (format!("/{}", rule.glob), detail_mode(rule.mode)))
        .collect();
    Ok((Some(matcher), modes))
}

fn matching_detail(
    matcher: Option<&Gitignore>,
    modes: &BTreeMap<String, Detail>,
    root: &Path,
    key: &RelativeKey,
) -> Result<Option<Detail>, Error> {
    let Some(matcher) = matcher else {
        return Ok(None);
    };
    let path = root.join(key.as_path());
    let matched = matcher.matched(&path, false);
    let Some(pattern) = matched.inner() else {
        return Ok(None);
    };
    modes
        .get(pattern.original())
        .copied()
        .map(Some)
        .ok_or_else(|| {
            Error::Operational(
                "matched detail rule could not be mapped to its configured mode".into(),
            )
        })
}

fn validate_excerpt_compatibility(settings: &ResolvedSettings) -> Result<(), Error> {
    if settings.options.search_coverage != SearchCoverage::Excerpts {
        return Ok(());
    }
    if settings
        .queries
        .iter()
        .any(|query| matches!(query.mode, search::Mode::Filename | search::Mode::Path))
    {
        return Err(Error::Validation(
            "search excerpts require content or symbol matches; choose --search-coverage full"
                .into(),
        ));
    }
    if !detail_mode(settings.options.detail).accepts_excerpts()
        || settings
            .options
            .detail_rule
            .iter()
            .any(|rule| !detail_mode(rule.mode).accepts_excerpts())
    {
        return Err(Error::Validation(
            "search excerpts are incompatible with outline or public-interface detail; choose --search-coverage full or a compatible detail"
                .into(),
        ));
    }
    Ok(())
}

fn search_hits(
    settings: &ResolvedSettings,
    baseline: &Baseline,
    selected: &BTreeSet<RelativeKey>,
    cancel: &Cancellation,
) -> Result<(BTreeMap<RelativeKey, Coverage>, SearchStatus), Error> {
    if settings.queries.is_empty() {
        return Ok((BTreeMap::new(), SearchStatus::default()));
    }

    let mut status = SearchStatus {
        requested: true,
        complete: true,
        ..SearchStatus::default()
    };
    let mut hits = BTreeMap::new();
    let mut candidates_left = search::CANDIDATE_LIMIT;
    let defaults = Limits::default();
    let mut bytes_left = defaults.total_bytes;
    let mut rows_left = defaults.result_rows;
    let full_baseline: BTreeSet<_> = if settings.options.search_action == SearchAction::Add {
        baseline
            .selection
            .iter()
            .filter(|selection| selection.coverage == Coverage::Full)
            .map(|selection| selection.key.clone())
            .collect()
    } else {
        BTreeSet::new()
    };

    for (index, original) in settings.queries.iter().enumerate() {
        cancel
            .check()
            .map_err(|error| Error::Operational(error.to_string()))?;
        let query = configured_query(original, settings);
        let matcher = query.compile().map_err(|_| {
            Error::Validation("invalid or oversized search query for the selected mode".into())
        })?;
        let matcher =
            matcher.ok_or_else(|| Error::Validation("search queries must not be blank".into()))?;
        let mut entries: Vec<Entry> = baseline
            .entries
            .values()
            .filter(|entry| query.includes(entry, selected.contains(&entry.key)))
            .cloned()
            .collect();
        let candidate_count = entries.len();
        entries.truncate(candidates_left);
        let candidates_capped = candidate_count > entries.len();
        let revision = Revision {
            root: baseline.root.identity,
            project: 1,
            catalog: 1,
            query: index as u64,
            selection: query.selection_dependent().then_some(1),
        };
        let results = search::run(
            search::Request {
                revision,
                root: baseline.root.clone(),
                entries,
                artifacts: Vec::new(),
                artifact_snapshot: Some(baseline.artifacts.clone()),
                discovery_complete: baseline.outcome == Outcome::Complete,
                candidates_capped,
                retry: false,
                limits: Limits {
                    total_bytes: bytes_left,
                    result_rows: rows_left,
                },
                matcher,
            },
            cancel,
            |_| {},
        );
        if results.interrupted {
            return Err(Error::Operational("search was cancelled".into()));
        }
        if let Some(error) = &results.error {
            return Err(Error::Operational(format!("search failed: {error}")));
        }

        candidates_left = candidates_left.saturating_sub(results.progress.examined);
        bytes_left = bytes_left.saturating_sub(results.budget_bytes);
        rows_left = rows_left.saturating_sub(results.rows.len());
        status.candidates_capped |= results.caps.candidates;
        status.total_bytes_capped |= results.caps.total_bytes;
        status.result_rows_capped |= results.caps.result_rows;
        status.skipped = status.skipped.saturating_add(results.progress.skipped);
        status.complete &= results.complete();

        if results.source_mutation.is_some() {
            status.queries.push(QueryStatus {
                ordinal: index + 1,
                candidate_count,
                results,
            });
            return Ok((hits, status));
        }

        for row in &results.rows {
            if !row.admitted
                || !baseline.entries.get(&row.key).is_some_and(|entry| {
                    entry.kind == EntryKind::File && entry.state == EntryState::Admitted
                })
            {
                continue;
            }
            if settings.options.search_coverage == SearchCoverage::Excerpts
                && full_baseline.contains(&row.key)
            {
                // The baseline already supplies this file in full. Still keep
                // the search Results for completeness and diagnostics, but an
                // unneeded excerpt must not turn an add into a hard failure.
                continue;
            }
            let coverage = match settings.options.search_coverage {
                SearchCoverage::Full => Coverage::Full,
                SearchCoverage::Excerpts => row
                    .excerpt(settings.options.excerpt_radius as usize)
                    .map_err(|error| {
                    Error::Validation(format!("{}: {error}", row.key.as_path().display()))
                })?,
            };
            match hits.entry(row.key.clone()) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(coverage);
                }
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    let combined = union_coverage(entry.get(), &coverage)?;
                    entry.insert(combined);
                }
            }
        }
        status.queries.push(QueryStatus {
            ordinal: index + 1,
            candidate_count,
            results,
        });
    }
    Ok((hits, status))
}

fn reject_source_mutations(status: &SearchStatus) -> Result<(), Error> {
    if let Some(mutation) = status
        .queries
        .iter()
        .find_map(|query| query.results.source_mutation.as_ref())
    {
        return Err(Error::Operational(mutation.to_string()));
    }
    Ok(())
}

fn configured_query(original: &Query, settings: &ResolvedSettings) -> Query {
    let mut query = original.clone();
    query.scope = if let Some(subtree) = &settings.search_subtree {
        Scope::Subtree(subtree.clone())
    } else {
        match settings.options.search_scope {
            SearchScope::Project => Scope::Project,
            SearchScope::Selected => Scope::Selected,
            SearchScope::Unselected => Scope::Unselected,
        }
    };
    query.types = Types {
        extensions: settings
            .search_extensions
            .iter()
            .map(OsString::from)
            .collect(),
        languages: Vec::new(),
    };
    query
}

fn union_coverage(left: &Coverage, right: &Coverage) -> Result<Coverage, Error> {
    match (left, right) {
        (Coverage::Full, _) | (_, Coverage::Full) => Ok(Coverage::Full),
        (
            Coverage::Excerpts {
                revision: left_revision,
                lines: left_lines,
            },
            Coverage::Excerpts {
                revision: right_revision,
                lines: right_lines,
            },
        ) if left_revision == right_revision => {
            let mut lines = left_lines.clone();
            lines.extend_from_slice(right_lines);
            Ok(Coverage::Excerpts {
                revision: left_revision.clone(),
                lines: source_span::merge(lines),
            })
        }
        (Coverage::Excerpts { .. }, Coverage::Excerpts { .. }) => Err(Error::Operational(
            "source changed between excerpt queries; refresh and retry".into(),
        )),
    }
}

fn intersect_coverage(left: &Coverage, right: &Coverage) -> Result<Coverage, Error> {
    match (left, right) {
        (Coverage::Full, coverage) | (coverage, Coverage::Full) => Ok(coverage.clone()),
        (
            Coverage::Excerpts {
                revision: left_revision,
                lines: left_lines,
            },
            Coverage::Excerpts {
                revision: right_revision,
                lines: right_lines,
            },
        ) if left_revision == right_revision => {
            let lines = left_lines
                .iter()
                .flat_map(|left| {
                    right_lines.iter().filter_map(move |right| {
                        let first = left.first.get().max(right.first.get());
                        let last = left.last.get().min(right.last.get());
                        (first <= last).then(|| source_span::range(first, last))
                    })
                })
                .collect();
            Ok(Coverage::Excerpts {
                revision: left_revision.clone(),
                lines: source_span::merge(lines),
            })
        }
        (Coverage::Excerpts { .. }, Coverage::Excerpts { .. }) => Err(Error::Operational(
            "source changed between excerpt queries; refresh and retry".into(),
        )),
    }
}

fn detail_mode(mode: DetailMode) -> Detail {
    match mode {
        DetailMode::Full => Detail::Full,
        DetailMode::Compact => Detail::Compact,
        DetailMode::Outline => Detail::Outline,
        DetailMode::PublicInterface => Detail::PublicInterface,
        DetailMode::PathOnly => Detail::PathOnly,
    }
}

fn summary_mode(mode: Summary) -> SummaryMode {
    match mode {
        Summary::Disabled => SummaryMode::Disabled,
        Summary::Compact => SummaryMode::Compact,
        Summary::Standard => SummaryMode::Standard,
        Summary::Detailed => SummaryMode::Detailed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::{Counts, Entry, EntryKind, Outcome, ResolvedRoot},
        catalog_policy::Reason,
        context_cli::tests::resolved,
        detection::DetectionReport,
        generation::{prepare_bound_plan, render_plan, TagGenerationRequest},
    };
    use std::{fs, path::PathBuf};

    fn key(path: &str) -> RelativeKey {
        RelativeKey::new(Path::new(path)).unwrap()
    }

    fn project(temp: &tempfile::TempDir, files: &[(&str, &str)]) -> PathBuf {
        let root = temp.path().join("source");
        fs::create_dir_all(&root).unwrap();
        for (path, content) in files {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        root
    }

    fn setup(temp: &tempfile::TempDir, flags: &[&str]) -> (Box<ResolvedSettings>, PreparedContext) {
        let mut args = vec!["--dir", "source"];
        args.extend_from_slice(flags);
        let settings = resolved(&args, temp.path());
        let prepared = resolve(&settings, &Cancellation::default()).unwrap();
        (settings, prepared)
    }

    fn explicit(plan: &PreparedContext) -> (&[Selection], Detail, bool) {
        let SelectionPolicy::Explicit {
            files,
            default_detail,
            annotate_original_lines,
        } = &plan.selection
        else {
            panic!("headless adapter returns explicit selection")
        };
        (files, *default_detail, *annotate_original_lines)
    }

    fn coverage<'a>(plan: &'a PreparedContext, path: &str) -> Option<&'a Coverage> {
        explicit(plan)
            .0
            .iter()
            .find(|selection| selection.key == key(path))
            .map(|selection| &selection.coverage)
    }

    #[test]
    fn query_scope_is_frozen_and_multi_query_excerpts_are_merged() {
        let temp = tempfile::tempdir().unwrap();
        project(
            &temp,
            &[
                ("seed.rs", "alpha\nbeta\n"),
                (
                    "candidate.rs",
                    "alpha here\nmiddle\ncenter\nnear\nbeta there\n",
                ),
                ("other.md", "alpha\nbeta\n"),
            ],
        );
        let (_, plan) = setup(
            &temp,
            &[
                "--select",
                "none",
                "--include-file",
                "seed.rs",
                "--search",
                "alpha",
                "--search",
                "beta",
                "--search-scope",
                "unselected",
                "--search-ext",
                "rs",
                "--search-action",
                "add",
                "--search-coverage",
                "excerpts",
                "--excerpt-radius",
                "2",
                "--line-numbers",
            ],
        );
        assert!(plan.search.complete);
        assert_eq!(plan.search.queries.len(), 2);
        for query in &plan.search.queries {
            assert_eq!(
                query
                    .results
                    .rows
                    .iter()
                    .map(|row| row.key.clone())
                    .collect::<Vec<_>>(),
                [key("candidate.rs")]
            );
        }
        assert_eq!(
            coverage(&plan, "seed.rs"),
            Some(&Coverage::Full),
            "add retains a selected whole file"
        );
        let Some(Coverage::Excerpts { lines, .. }) = coverage(&plan, "candidate.rs") else {
            panic!("search-created selection retains excerpt coverage");
        };
        assert_eq!(lines.as_slice(), &[source_span::range(1, 5)]);
        let fingerprints: Vec<_> = plan
            .search
            .queries
            .iter()
            .map(|query| query.results.rows[0].fingerprint.unwrap())
            .collect();
        assert_eq!(fingerprints[0], fingerprints[1]);
        assert!(coverage(&plan, "other.md").is_none());
        assert!(explicit(&plan).2);
    }

    #[test]
    fn add_replace_and_intersect_apply_once_after_the_query_union() {
        for (action, expected) in [
            ("add", ["full", "excerpt", "absent"]),
            ("replace", ["excerpt", "excerpt", "absent"]),
            ("intersect", ["excerpt", "absent", "absent"]),
        ] {
            let temp = tempfile::tempdir().unwrap();
            project(
                &temp,
                &[
                    ("seed.rs", "needle first\n"),
                    ("new.rs", "needle second\n"),
                    ("other.rs", "unmatched\n"),
                ],
            );
            let (_, plan) = setup(
                &temp,
                &[
                    "--select",
                    "none",
                    "--include-file",
                    "seed.rs",
                    "--search",
                    "needle",
                    "--search-action",
                    action,
                    "--search-coverage",
                    "excerpts",
                    "--excerpt-radius",
                    "0",
                ],
            );
            for (path, kind) in [
                ("seed.rs", expected[0]),
                ("new.rs", expected[1]),
                ("other.rs", expected[2]),
            ] {
                match (kind, coverage(&plan, path)) {
                    ("full", Some(Coverage::Full))
                    | ("excerpt", Some(Coverage::Excerpts { .. }))
                    | ("absent", None) => {}
                    (expected, actual) => {
                        panic!("{action} {path}: expected {expected}, got {actual:?}")
                    }
                }
            }
        }
    }

    #[test]
    fn empty_search_results_apply_each_action_without_fabricating_hits() {
        for (action, expected_count) in [("add", 1), ("replace", 0), ("intersect", 0)] {
            let temp = tempfile::tempdir().unwrap();
            project(&temp, &[("seed.rs", "available\n")]);
            let (_, plan) = setup(
                &temp,
                &[
                    "--select",
                    "none",
                    "--include-file",
                    "seed.rs",
                    "--search",
                    "not-present",
                    "--search-action",
                    action,
                ],
            );
            assert!(plan.search.complete);
            assert!(plan.search.queries[0].results.rows.is_empty());
            assert_eq!(explicit(&plan).0.len(), expected_count);
        }
    }

    #[test]
    fn changed_search_source_is_a_hard_failure_even_with_partial_acceptance() {
        for action in ["add", "replace"] {
            let temp = tempfile::tempdir().unwrap();
            let root = project(
                &temp,
                &[
                    ("a_changed.rs", "needle old\n"),
                    ("z_valid.rs", "needle valid\n"),
                ],
            );
            let settings = resolved(
                &[
                    "--dir",
                    "source",
                    "--select",
                    "none",
                    "--search",
                    "needle",
                    "--search-action",
                    action,
                    "--allow-partial",
                ],
                temp.path(),
            );
            let cancel = Cancellation::default();
            let baseline = context_selection::resolve(&settings, &cancel).unwrap();
            fs::write(root.join("a_changed.rs"), "mutated candidate is longer\n").unwrap();
            let frozen_selection = baseline
                .selection
                .iter()
                .map(|selection| selection.key.clone())
                .collect();
            let (hits, status) =
                search_hits(&settings, &baseline, &frozen_selection, &cancel).unwrap();
            assert!(hits.is_empty());
            assert!(!status.complete);
            let results = &status.queries[0].results;
            assert_eq!(
                results
                    .rows
                    .iter()
                    .map(|row| row.key.clone())
                    .collect::<Vec<_>>(),
                [key("z_valid.rs")],
                "valid matches are retained alongside the changed candidate"
            );
            assert_eq!(
                results.source_mutation.as_ref().unwrap().key,
                key("a_changed.rs")
            );
            assert!(matches!(
                reject_source_mutations(&status),
                Err(Error::Operational(message)) if message.contains("a_changed.rs")
            ));
            assert!(matches!(
                prepare(&settings, baseline, &cancel),
                Err(Error::Operational(message)) if message.contains("a_changed.rs")
            ));
        }
    }

    #[test]
    fn add_keeps_full_baseline_without_building_unusable_excerpts() {
        let content = "needle\nother\n".repeat(257);
        let temp = tempfile::tempdir().unwrap();
        project(&temp, &[("disjoint.rs", &content)]);
        let (settings, plan) = setup(
            &temp,
            &[
                "--select",
                "none",
                "--include-file",
                "disjoint.rs",
                "--search",
                "needle",
                "--search-action",
                "add",
                "--search-coverage",
                "excerpts",
                "--excerpt-radius",
                "0",
            ],
        );
        assert!(plan.search.complete);
        let query = &plan.search.queries[0].results;
        assert!(query.complete());
        assert_eq!(query.rows[0].match_count, 257);
        assert_eq!(coverage(&plan, "disjoint.rs"), Some(&Coverage::Full));
        assert!(matches!(
            resolve(
                &resolved(
                    &[
                        "--dir",
                        "source",
                        "--select",
                        "none",
                        "--include-file",
                        "disjoint.rs",
                        "--search",
                        "needle",
                        "--search-action",
                        "replace",
                        "--search-coverage",
                        "excerpts",
                        "--excerpt-radius",
                        "0",
                    ],
                    temp.path(),
                ),
                &Cancellation::default()
            ),
            Err(Error::Validation(message)) if message.contains("Too many disjoint match lines")
        ));
        assert_eq!(settings.options.search_action, SearchAction::Add);
    }

    #[test]
    fn project_selected_and_unselected_scopes_are_based_on_the_original_selection() {
        let temp = tempfile::tempdir().unwrap();
        project(
            &temp,
            &[
                ("chosen.rs", "scope-marker\n"),
                ("other.rs", "scope-marker\n"),
                ("nested/last.rs", "scope-marker\n"),
            ],
        );
        for (scope, expected) in [
            ("project", vec!["chosen.rs", "nested/last.rs", "other.rs"]),
            ("selected", vec!["chosen.rs"]),
            ("unselected", vec!["nested/last.rs", "other.rs"]),
        ] {
            let (_, plan) = setup(
                &temp,
                &[
                    "--select",
                    "none",
                    "--include-file",
                    "chosen.rs",
                    "--search",
                    "scope-marker",
                    "--search-scope",
                    scope,
                ],
            );
            let mut rows: Vec<_> = plan.search.queries[0]
                .results
                .rows
                .iter()
                .map(|row| row.key.as_path().to_str().unwrap().replace('\\', "/"))
                .collect();
            rows.sort();
            assert_eq!(
                rows,
                expected.into_iter().map(String::from).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn missing_subtree_and_incompatible_excerpt_options_fail_closed() {
        let temp = tempfile::tempdir().unwrap();
        project(&temp, &[("source.rs", "needle\n")]);
        let mut args = vec![
            "--dir",
            "source",
            "--search",
            "needle",
            "--search-subtree",
            "missing",
        ];
        let settings = resolved(&args, temp.path());
        assert!(matches!(
            resolve(&settings, &Cancellation::default()),
            Err(Error::Validation(message)) if message.contains("search subtree") && message.contains("not discovered")
        ));

        args = vec![
            "--dir",
            "source",
            "--search",
            "source.rs",
            "--search-mode",
            "filename",
            "--search-coverage",
            "excerpts",
        ];
        assert!(context_cli::tests::failure(&args, temp.path()).contains("excerpts require"));

        args = vec![
            "--dir",
            "source",
            "--search",
            "needle",
            "--search-coverage",
            "excerpts",
            "--detail-rule",
            "*.rs=outline",
        ];
        assert!(context_cli::tests::failure(&args, temp.path()).contains("excerpts require"));
    }

    #[test]
    fn partial_discovery_and_search_skips_remain_separate_from_hits() {
        let temp = tempfile::tempdir().unwrap();
        let root = project(
            &temp,
            &[
                (
                    "src/large.rs",
                    &"needle ".repeat(search::FILE_LIMIT / "needle ".len() + 1),
                ),
                ("keep.rs", "needle\n"),
                ("blocked/.gitignore", &"x".repeat(4097)),
                ("blocked/private.rs", "needle must not be searched\n"),
            ],
        );
        let settings = resolved(
            &["--dir", "source", "--search", "needle", "--select", "all"],
            temp.path(),
        );
        let plan = resolve(&settings, &Cancellation::default()).unwrap();
        assert_eq!(plan.baseline.outcome, Outcome::Partial);
        assert!(!plan.search.complete);
        let result = &plan.search.queries[0].results;
        assert!(!result.discovery_complete);
        assert!(result.progress.skipped > 0);
        assert!(!plan
            .baseline
            .entries
            .contains_key(&key("blocked/private.rs")));
        assert!(result
            .rows
            .iter()
            .all(|row| row.key != key("blocked/private.rs")));
        assert!(result
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.reason == search::Skip::TooLarge));
        assert!(root.join("keep.rs").exists());
    }

    #[test]
    fn detail_rules_facts_duplicates_and_line_annotations_map_to_shared_options() {
        let temp = tempfile::tempdir().unwrap();
        project(
            &temp,
            &[
                ("src/a.rs", "pub fn a() {}\n"),
                ("src/b.rs", "pub fn b() {}\n"),
                ("notes.txt", "synthetic non-Rust notes\n"),
            ],
        );
        let (_, plan) = setup(
            &temp,
            &[
                "--select",
                "none",
                "--include-file",
                "src/a.rs",
                "--include-file",
                "src/b.rs",
                "--include-file",
                "notes.txt",
                "--detail",
                "compact",
                "--detail-rule",
                "src/a.rs=outline",
                "--detail-rule",
                "src/*.rs=public-interface",
                "--detail-rule",
                "src/b.rs=outline",
                "--detail-rule",
                "notes.txt=compact",
                "--summary",
                "detailed",
                "--line-numbers",
                "--duplicates",
                "detect",
            ],
        );
        let (files, default_detail, annotate) = explicit(&plan);
        assert_eq!(default_detail, Detail::Compact);
        assert!(annotate);
        assert_eq!(
            files
                .iter()
                .map(|file| (file.key.as_path().to_owned(), file.detail))
                .collect::<Vec<_>>(),
            [
                (PathBuf::from("notes.txt"), Some(Detail::Compact)),
                (PathBuf::from("src/a.rs"), Some(Detail::PublicInterface)),
                (PathBuf::from("src/b.rs"), Some(Detail::Outline)),
            ]
        );
        assert_eq!(plan.package.mode, SummaryMode::Detailed);
        assert_eq!(plan.package.facts.rows.len(), plan.baseline.entries.len());
        assert!(plan.package.detect_duplicates);
        assert!(!plan.package.omit_duplicates);
        assert!(plan.package.representatives.is_empty());
    }

    #[test]
    fn duplicate_modes_map_to_shared_package_options() {
        let temp = tempfile::tempdir().unwrap();
        project(&temp, &[("same.rs", "fn same() {}\n")]);
        for (mode, detect, omit) in [
            ("off", false, false),
            ("detect", true, false),
            ("omit", true, true),
        ] {
            let (_, plan) = setup(&temp, &["--select", "all", "--duplicates", mode]);
            assert_eq!(plan.package.detect_duplicates, detect);
            assert_eq!(plan.package.omit_duplicates, omit);
            assert!(plan.package.representatives.is_empty());
        }
    }

    fn render_request(plan: &PreparedContext, settings: &ResolvedSettings) -> TagGenerationRequest {
        TagGenerationRequest {
            root_dir: plan.baseline.root.path.clone(),
            selection: plan.selection.clone(),
            output_path: settings.output.path.clone(),
            additional_commands: String::new(),
            preset_texts: Vec::new(),
            composed_instructions: Some(String::new()),
            copy_to_clipboard: false,
            open_after: false,
        }
    }

    #[test]
    fn rust_fallback_and_preferred_duplicate_alias_use_the_shared_renderer() {
        let temp = tempfile::tempdir().unwrap();
        project(
            &temp,
            &[
                ("a.rs", "pub fn same() {}\n"),
                ("b.rs", "pub fn same() {}\n"),
                ("notes.txt", "synthetic non-Rust text\n"),
            ],
        );
        let (settings, plan) = setup(
            &temp,
            &[
                "--select",
                "none",
                "--include-file",
                "a.rs",
                "--include-file",
                "b.rs",
                "--include-file",
                "notes.txt",
                "--detail",
                "compact",
                "--detail-rule",
                "notes.txt=compact",
                "--summary",
                "disabled",
                "--duplicates",
                "omit",
                "--duplicate-prefer",
                "b.rs",
            ],
        );
        assert!(plan.package.omit_duplicates);
        assert!(plan.package.require_representative_equivalence);
        assert_eq!(plan.package.representatives, BTreeSet::from([key("b.rs")]));
        let request = render_request(&plan, &settings);
        let mut export = Vec::new();
        let render = prepare_bound_plan(
            &request,
            &Cancellation::default(),
            |_| {},
            Some(plan.baseline.root.identity),
            Some(plan.package.clone()),
        )
        .unwrap();
        let rendered = render_plan(&render, &mut export, &Cancellation::default(), |_| {}).unwrap();
        assert_eq!(
            rendered.detail.aliases,
            BTreeMap::from([(key("a.rs"), key("b.rs"))])
        );
        assert!(rendered.detail.files[&key("notes.txt")].fallback.is_some());
        assert_eq!(
            rendered.detail.files[&key("notes.txt")].actual,
            Detail::Full
        );
        assert!(String::from_utf8(export)
            .unwrap()
            .contains("requested Compact source; using Full source"));
    }

    #[test]
    fn preferred_duplicate_must_be_selected_and_representation_equivalent() {
        let temp = tempfile::tempdir().unwrap();
        project(
            &temp,
            &[
                ("a.rs", "pub fn same() {}\n"),
                ("b.rs", "pub fn same() {}\n"),
            ],
        );
        let settings = resolved(
            &[
                "--dir",
                "source",
                "--select",
                "none",
                "--include-file",
                "a.rs",
                "--duplicates",
                "omit",
                "--duplicate-prefer",
                "b.rs",
            ],
            temp.path(),
        );
        assert!(matches!(
            resolve(&settings, &Cancellation::default()),
            Err(Error::Validation(message)) if message.contains("must refer to a file selected")
        ));

        let (settings, plan) = setup(
            &temp,
            &[
                "--select",
                "none",
                "--include-file",
                "a.rs",
                "--include-file",
                "b.rs",
                "--detail",
                "compact",
                "--detail-rule",
                "b.rs=path-only",
                "--summary",
                "disabled",
                "--duplicates",
                "omit",
                "--duplicate-prefer",
                "b.rs",
            ],
        );
        let request = render_request(&plan, &settings);
        let render = prepare_bound_plan(
            &request,
            &Cancellation::default(),
            |_| {},
            Some(plan.baseline.root.identity),
            Some(plan.package.clone()),
        )
        .unwrap();
        let error = render_plan(&render, Vec::new(), &Cancellation::default(), |_| {}).unwrap_err();
        assert!(error.to_string().contains("not equivalent"));
    }

    #[test]
    fn excerpts_remain_fingerprint_bound_after_same_size_edit() {
        let temp = tempfile::tempdir().unwrap();
        project(&temp, &[("source.rs", "needle old\n")]);
        let (settings, plan) = setup(
            &temp,
            &[
                "--select",
                "none",
                "--search",
                "needle",
                "--search-coverage",
                "excerpts",
                "--excerpt-radius",
                "0",
            ],
        );
        let old_len = fs::metadata(temp.path().join("source/source.rs"))
            .unwrap()
            .len();
        fs::write(temp.path().join("source/source.rs"), "needle new\n").unwrap();
        assert_eq!(
            fs::metadata(temp.path().join("source/source.rs"))
                .unwrap()
                .len(),
            old_len
        );
        let request = render_request(&plan, &settings);
        let render = prepare_bound_plan(
            &request,
            &Cancellation::default(),
            |_| {},
            Some(plan.baseline.root.identity),
            Some(plan.package.clone()),
        )
        .unwrap();
        let error = render_plan(&render, Vec::new(), &Cancellation::default(), |_| {}).unwrap_err();
        assert!(error.to_string().contains("fingerprint"));
    }

    #[test]
    fn excerpt_union_rejects_ranges_from_different_source_revisions() {
        let left = Coverage::Excerpts {
            revision: crate::context::ContentRevision([1; 32]),
            lines: vec![source_span::range(1, 2)],
        };
        let right = Coverage::Excerpts {
            revision: crate::context::ContentRevision([2; 32]),
            lines: vec![source_span::range(3, 4)],
        };
        assert!(matches!(
            union_coverage(&left, &right),
            Err(Error::Operational(message)) if message.contains("source changed")
        ));
    }

    #[test]
    fn candidate_cap_and_search_diagnostics_are_preserved() {
        let temp = tempfile::tempdir().unwrap();
        project(&temp, &[]);
        let settings = resolved(
            &[
                "--dir",
                "source",
                "--select",
                "none",
                "--search",
                "never-matches",
                "--search-mode",
                "filename",
            ],
            temp.path(),
        );
        let entries: BTreeMap<_, _> = (0..=search::CANDIDATE_LIMIT)
            .map(|index| {
                let key = key(&format!("candidate-{index:05}.txt"));
                (
                    key.clone(),
                    Entry {
                        key,
                        kind: EntryKind::File,
                        state: EntryState::Admitted,
                        reason: Reason::Ordinary,
                        bytes: Some(1),
                        modified: None,
                        identity: None,
                        detection: Default::default(),
                    },
                )
            })
            .collect();
        let baseline = Baseline {
            root: ResolvedRoot {
                path: settings.root.clone(),
                identity: settings.root_chain.leaf(),
            },
            entries,
            detection: DetectionReport::default(),
            counts: Counts::default(),
            outcome: Outcome::Complete,
            diagnostics: Vec::new(),
            unmatched_globs: Vec::new(),
            selection: Vec::new(),
            destination: context_selection::DestinationEvidence::Absent,
            publication: crate::publication::Destination::classify_headless(
                &settings.root_chain,
                &settings.output.requested,
                crate::publication::Replacement::Verified,
                &Cancellation::default(),
            )
            .unwrap(),
            controls: Default::default(),
            artifacts: Default::default(),
        };
        let plan = prepare(&settings, baseline, &Cancellation::default()).unwrap();
        assert!(!plan.search.complete);
        assert!(plan.search.candidates_capped);
        assert!(!plan.search.total_bytes_capped);
        assert!(!plan.search.result_rows_capped);
        let result = &plan.search.queries[0].results;
        assert!(result.capped && result.caps.candidates);
        assert_eq!(result.progress.candidates, search::CANDIDATE_LIMIT);
        assert_eq!(result.progress.examined, search::CANDIDATE_LIMIT);
        assert!(result.diagnostics.is_empty());
    }
}
