//! Headless discovery and baseline selection. This is not a render plan or
//! authority to publish; later phases must revalidate live inputs and output.
#![allow(dead_code)] // M2 consumes the evidence and exact baseline.

use crate::{
    catalog::{
        self, Artifacts, Counts, Diagnostic, Entries, EntryKind, EntryState, Outcome, ResolvedRoot,
        ScanRequest, ScanRoot, ScanUpdate,
    },
    catalog_policy::{headless_matcher, protected, CatalogPolicy, Reason},
    context::{Cancellation, Coverage, RelativeKey, Selection},
    context_cli::{Overwrite, ResolvedSettings, Select},
    detection::DetectionReport,
    file_ops::replaceable_wrapper,
    publication::{self, DirectoryChain},
};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read},
    path::Path,
};

#[derive(Debug)]
pub(crate) enum Error {
    Validation(String),
    Operational(String),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DestinationEvidence {
    Absent,
    ExistingWrapper,
    ExistingExternalOrdinary,
}

pub(crate) struct Baseline {
    pub root: ResolvedRoot,
    pub entries: Entries,
    pub detection: DetectionReport,
    pub counts: Counts,
    pub outcome: Outcome,
    pub diagnostics: Vec<Diagnostic>,
    pub unmatched_globs: Vec<String>,
    pub selection: Vec<Selection>,
    pub destination: DestinationEvidence,
    pub artifacts: Artifacts,
}

const DESTINATION_PROBE_LIMIT: u64 = 64 * 1024 * 1024;
const MAX_REPORTED_DIAGNOSTICS: usize = 128;

fn operational(path: &Path, err: io::Error) -> Error {
    Error::Operational(format!("{}: {err}", path.display()))
}

fn destination(
    settings: &ResolvedSettings,
    cancel: &Cancellation,
) -> Result<DestinationEvidence, Error> {
    let output = &settings.output;
    let path = &output.path;
    let invalid = |reason| Error::Validation(format!("{}: {reason}", path.display()));
    if path.ancestors().any(protected)
        || path.file_name().is_some_and(|name| {
            name.as_encoded_bytes()
                .get(..publication::TEMP_PREFIX.len())
                .is_some_and(|prefix| {
                    prefix.eq_ignore_ascii_case(publication::TEMP_PREFIX.as_bytes())
                })
        })
    {
        return Err(invalid("protected or reserved output path"));
    }
    output.parent.check().map_err(|e| operational(path, e))?;
    let requested_parent = output.requested.parent().expect("resolved output parent");
    let parent = DirectoryChain::capture(requested_parent).map_err(|e| operational(path, e))?;
    if parent.leaf() != output.parent.leaf() {
        return Err(invalid("output parent changed; retry"));
    }
    let changed = || {
        Error::Operational(format!(
            "{}: output changed during selection; retry",
            path.display()
        ))
    };
    let mut file = match (publication::open_file(path), output.existing) {
        (Err(e), None) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(DestinationEvidence::Absent)
        }
        (Ok(file), Some(stamp))
            if publication::inspect(&file).map_err(|e| operational(path, e))? == stamp =>
        {
            file
        }
        _ => return Err(changed()),
    };
    let stamp = output.existing.expect("existing output");
    let resolved_path = path.canonicalize().map_err(|e| operational(path, e))?;
    if resolved_path.ancestors().any(protected) {
        return Err(invalid("output resolves to a protected path"));
    }
    if stamp.links != 1
        || settings
            .inputs
            .iter()
            .any(|input| input.stamp.identity == stamp.identity)
    {
        return Err(invalid(
            "output aliases a recipe, instruction, store or another file",
        ));
    }
    if settings.options.overwrite == Overwrite::Never {
        return Err(invalid("output already exists (--overwrite never)"));
    }
    // The existing file has one link, but its containing directory could have
    // another spelling. Compare directory identities, not string prefixes.
    let mut in_root = false;
    for dir in path.parent().expect("resolved output parent").ancestors() {
        if DirectoryChain::capture(dir)
            .map_err(|e| operational(path, e))?
            .leaf()
            == settings.root_chain.leaf()
        {
            in_root = true;
            break;
        }
    }
    let verified = (|| -> io::Result<bool> {
        let mut bytes = Vec::new();
        let mut first = [0];
        if file.read(&mut first)? == 0 || !matches!(first[0], b'<' | b'*') {
            return Ok(false);
        }
        if stamp.size > DESTINATION_PROBE_LIMIT {
            return Err(io::Error::other(
                "existing wrapper candidate exceeds the bounded classification limit",
            ));
        }
        bytes.push(first[0]);
        publication::read_chunks(
            (&mut file).take(DESTINATION_PROBE_LIMIT),
            cancel,
            None,
            |chunk| bytes.extend_from_slice(chunk),
        )?;
        if bytes.len() as u64 != stamp.size {
            return Err(io::Error::other(
                "output size changed during classification",
            ));
        }
        Ok(replaceable_wrapper(&bytes))
    })()
    .map_err(|e| operational(path, e))?;
    output.parent.check().map_err(|e| operational(path, e))?;
    parent.check().map_err(|e| operational(path, e))?;
    if publication::inspect(&file).map_err(|e| operational(path, e))? != stamp
        || publication::open_file(path)
            .and_then(|file| publication::inspect(&file))
            .map_err(|e| operational(path, e))?
            != stamp
    {
        return Err(changed());
    }
    if verified {
        Ok(DestinationEvidence::ExistingWrapper)
    } else if !in_root && settings.options.overwrite == Overwrite::External {
        Ok(DestinationEvidence::ExistingExternalOrdinary)
    } else {
        Err(invalid(
            "existing output is not a replaceable wrapper; choose a new output path",
        ))
    }
}

pub(crate) fn resolve(
    settings: &ResolvedSettings,
    cancel: &Cancellation,
) -> Result<Baseline, Error> {
    resolve_with_hook(settings, cancel, &|_, _| {})
}

fn resolve_with_hook(
    settings: &ResolvedSettings,
    cancel: &Cancellation,
    hook: &dyn Fn(catalog::Operation, &Path),
) -> Result<Baseline, Error> {
    let options = &settings.options;
    let root_request = options.dir.as_deref().expect("resolved root");
    cancel.check().map_err(|e| operational(root_request, e))?;
    let root_chain =
        DirectoryChain::capture(root_request).map_err(|e| operational(root_request, e))?;
    if root_chain.leaf() != settings.root_chain.leaf() {
        return Err(Error::Operational("project root changed; retry".into()));
    }
    if settings.root.ancestors().any(protected) {
        return Err(Error::Validation(
            "project root is inside a protected path".into(),
        ));
    }
    let root_candidate = ResolvedRoot {
        path: settings.root.clone(),
        identity: settings.root_chain.leaf(),
    };
    if options.include.len() > 1024 {
        return Err(Error::Validation(
            "too many include globs (maximum 1024)".into(),
        ));
    }
    // Separate compiled matchers preserve unmatched evidence for every rule.
    let include = options
        .include
        .iter()
        .map(|glob| headless_matcher(&settings.root, [glob.as_str()]).map_err(Error::Validation))
        .collect::<Result<Vec<_>, _>>()?;
    let excludes = headless_matcher(&settings.root, options.exclude.iter().map(String::as_str))
        .map_err(Error::Validation)?;
    let destination = destination(settings, cancel)?;
    let mut paths = vec![settings.output.path.clone()];
    let mut identities = settings
        .output
        .existing
        .iter()
        .map(|stamp| stamp.identity)
        .collect::<Vec<_>>();
    for input in &settings.inputs {
        cancel
            .check()
            .map_err(|e| operational(&input.requested, e))?;
        input
            .parent
            .check()
            .map_err(|e| operational(&input.requested, e))?;
        let opened =
            |path| publication::open_file(path).and_then(|file| publication::inspect(&file));
        if opened(&input.requested).map_err(|e| operational(&input.requested, e))? != input.stamp
            || opened(&input.canonical).map_err(|e| operational(&input.canonical, e))?
                != input.stamp
        {
            return Err(Error::Operational(format!(
                "{}: auxiliary input changed; retry",
                input.requested.display()
            )));
        }
        paths.push(input.canonical.clone());
        paths.push(input.requested.clone());
        identities.push(input.stamp.identity);
    }
    // Before exclusion, validate output independently of the scan and soft
    // policies. These snapshots remain exclusions even after a path changes.
    let artifacts = Artifacts::snapshots(paths, identities);
    let request = ScanRequest {
        revision: 0,
        root: ScanRoot::Refresh(root_candidate),
        artifacts: vec![],
        policy: CatalogPolicy {
            recursive: options.recursive,
            headless: true,
            smart: options.smart_exclusions,
            gitignore: options.respect_gitignore,
            ..CatalogPolicy::default()
        },
    };
    let mut root = None;
    let mut entries = Entries::new();
    let mut diagnostics = Vec::new();
    let update = catalog::scan_headless(
        &request,
        cancel,
        &mut |update| {
            match update {
                ScanUpdate::Validated(resolved) => root = Some(resolved),
                ScanUpdate::Rejected(diagnostic) => diagnostics.push(diagnostic),
                ScanUpdate::Batch {
                    entries: batch,
                    diagnostics: messages,
                    ..
                } => {
                    entries.extend(batch.into_iter().map(|entry| (entry.key.clone(), entry)));
                    diagnostics.extend(
                        messages
                            .into_iter()
                            .take(MAX_REPORTED_DIAGNOSTICS - diagnostics.len()),
                    );
                }
                ScanUpdate::Finished { .. } => unreachable!("scan returns its terminal update"),
            }
            true
        },
        hook,
        artifacts.clone(),
        excludes,
    );
    let ScanUpdate::Finished {
        outcome,
        counts,
        detection,
    } = update
    else {
        unreachable!("scan must return a terminal update");
    };
    let root = match (outcome, root) {
        (Outcome::Complete | Outcome::Partial, Some(root)) => root,
        _ => {
            return Err(Error::Operational(format!(
                "project discovery {outcome:?}: {}",
                diagnostics.first().map_or_else(
                    || settings.root.display().to_string(),
                    |d| format!(
                        "{}: {} ({:?})",
                        settings.root.display(),
                        d.operation,
                        d.error
                    )
                )
            )))
        }
    };
    root_chain
        .check()
        .map_err(|e| operational(root_request, e))?;

    let mut exact = BTreeSet::new();
    for key in &settings.include_files {
        require_file(&entries, key, outcome)?;
        exact.insert(key);
    }
    let mut matched = vec![false; include.len()];
    let mut selection = Vec::new();
    for entry in entries
        .values()
        .filter(|entry| entry.kind == EntryKind::File && entry.state == EntryState::Admitted)
    {
        cancel.check().map_err(|e| operational(&root.path, e))?;
        let path = entry.key.as_path();
        let recommended = match options.select {
            Select::Auto => !entry.detection.recommendations.is_empty(),
            Select::All => true,
            Select::None => false,
            Select::Extensions => path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| settings.extensions.contains(&ext.to_ascii_lowercase())),
        };
        let mut glob_match = false;
        for (rule, hit) in include.iter().zip(&mut matched) {
            if rule.matched(path, false).is_ignore() {
                *hit = true;
                glob_match = true;
            }
        }
        if recommended || glob_match || exact.contains(&entry.key) {
            selection.push(Selection {
                key: entry.key.clone(),
                coverage: Coverage::Full,
                detail: None,
            });
        }
    }
    let unmatched_globs = options
        .include
        .iter()
        .zip(matched)
        .filter_map(|(glob, hit)| (!hit).then(|| glob.clone()))
        .collect();
    Ok(Baseline {
        root,
        entries,
        detection,
        counts,
        outcome,
        diagnostics,
        unmatched_globs,
        selection,
        destination,
        artifacts,
    })
}

fn require_file(entries: &Entries, key: &RelativeKey, outcome: Outcome) -> Result<(), Error> {
    let path = key.as_path();
    for candidate in path
        .ancestors()
        .filter_map(|path| RelativeKey::new(path).ok())
    {
        let Some(entry) = entries.get(&candidate) else {
            continue;
        };
        if entry.state == EntryState::Admitted {
            if candidate != *key {
                continue;
            }
            if entry.kind == EntryKind::File {
                return Ok(());
            }
            return Err(Error::Validation(format!(
                "{}: explicit include is not a file",
                path.display()
            )));
        }
        let message = match &entry.reason {
            Reason::NonRecursive => "outside root-only scope; enable --recursive".into(),
            Reason::UserPattern { pattern, .. } => format!(
                "excluded by --exclude {}; change the exclusion",
                pattern.strip_prefix('/').unwrap_or(pattern)
            ),
            Reason::GitRule { file, pattern, .. } => format!(
                "excluded by {} rule {pattern:?}; change the rule or use --no-respect-gitignore",
                file.display()
            ),
            Reason::Smart(reason) => {
                format!("smart exclusion ({reason}); use --no-smart-exclusions if intentional")
            }
            Reason::Protected => "protected path cannot be included".into(),
            Reason::Artifact => "output, wrapper or auxiliary input cannot be included".into(),
            Reason::Safety(reason) => (*reason).into(),
            other => format!("{other:?}"),
        };
        let detail = format!(
            "{}: explicit include blocked at {}: {message}",
            path.display(),
            candidate.as_path().display()
        );
        return Err(if entry.state == EntryState::Unreadable {
            Error::Operational(detail)
        } else {
            Error::Validation(detail)
        });
    }
    if outcome == Outcome::Partial {
        Err(Error::Operational(format!(
            "{}: explicit include was not discovered; catalog scan was incomplete",
            path.display()
        )))
    } else {
        Err(Error::Validation(format!(
            "{}: explicit include was not discovered",
            path.display()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::{tests::write, Operation},
        context_cli::tests::{failure, resolved},
        file_ops::FOOTER,
    };

    fn select(root: &Path, flags: &[&str]) -> Result<Baseline, Error> {
        let mut args = vec!["--dir", "."];
        args.extend_from_slice(flags);
        resolve(&resolved(&args, root), &Cancellation::default())
    }

    fn keys(baseline: &Baseline) -> Vec<String> {
        baseline
            .selection
            .iter()
            .map(|entry| {
                assert_eq!(entry.coverage, Coverage::Full);
                assert_eq!(entry.detail, None);
                entry.key.as_path().to_str().unwrap().replace('\\', "/")
            })
            .collect()
    }

    fn message(result: Result<Baseline, Error>) -> String {
        match result {
            Err(Error::Validation(message)) => message,
            Err(Error::Operational(message)) => panic!("unexpected operational failure: {message}"),
            Ok(_) => panic!("expected validation failure"),
        }
    }

    #[test]
    fn selection_modes_use_recommendations_group_union_and_exact_additions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (path, content) in [
            (
                "Cargo.toml",
                "[package]\nname = 'fixture'\nversion = '0.0.0'",
            ),
            ("package.json", "{\"name\":\"fixture\"}"),
            ("README.md", "A synthetic project."),
            (".hidden.RS", "fn hidden() {}"),
            ("src/main.rs", "fn main() {}"),
            ("site/index.html", "<!doctype html>"),
            ("site/style.css", "div {}"),
            ("site/script.js", "let fixture = 1;"),
            ("site/types.ts", "type Fixture = number;"),
            ("NOTES", "fixture"),
            ("unrecognized.dat", "fixture"),
        ] {
            write(root, path, content);
        }
        let auto = select(root, &[]).unwrap();
        assert_eq!(
            keys(&auto),
            [
                ".hidden.RS",
                "Cargo.toml",
                "README.md",
                "package.json",
                "site/index.html",
                "site/script.js",
                "site/style.css",
                "site/types.ts",
                "src/main.rs"
            ]
        );
        let ext = select(
            root,
            &[
                "--file-type",
                "rUsT",
                "--ext",
                ".TS",
                "--include-file",
                "NOTES",
                "--include",
                "site/*.css",
            ],
        )
        .unwrap();
        assert_eq!(
            keys(&ext),
            [
                ".hidden.RS",
                "NOTES",
                "site/style.css",
                "site/types.ts",
                "src/main.rs"
            ]
        );
        let all = select(root, &["--select", "all"]).unwrap();
        assert_eq!(all.selection.len(), 11);
        let none = select(
            root,
            &[
                "--select",
                "none",
                "--include",
                "**/*.js",
                "--include-file",
                "NOTES",
            ],
        )
        .unwrap();
        assert_eq!(keys(&none), ["NOTES", "site/script.js"]);
        assert!(failure(&["--dir", ".", "--file-type", "nonexistent"], root)
            .contains("unknown file-type group"));
    }

    #[test]
    fn root_only_never_enumerates_or_reads_descendants() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "top.rs", "fn top() {}");
        write(root, "src/.gitignore", "*\n");
        write(root, "src/deeper/package.json", "{}");
        let settings = resolved(&["--dir", ".", "--no-recursive", "--select", "all"], root);
        let result = resolve_with_hook(&settings, &Cancellation::default(), &|op, path| {
            if op == Operation::Enumerate {
                assert_eq!(path, settings.root);
            } else {
                assert_eq!(path.parent(), Some(settings.root.as_path()));
            }
        })
        .unwrap();
        assert_eq!(keys(&result), ["top.rs"]);
        assert_eq!(result.outcome, Outcome::Complete);
        assert_eq!(result.counts.pruned_directories, 1);
        assert_eq!(result.counts.observed, 2);
        assert!(message(select(
            root,
            &[
                "--no-recursive",
                "--include-file",
                "src/deeper/package.json"
            ]
        ))
        .contains("root-only"));
    }

    #[test]
    fn rerun_observes_additions_and_deletions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "old.rs", "fn old() {}");
        let settings = resolved(&["--dir", "."], root);
        assert_eq!(
            keys(&resolve(&settings, &Cancellation::default()).unwrap()),
            ["old.rs"]
        );
        fs::remove_file(root.join("old.rs")).unwrap();
        write(root, "new.rs", "fn new() {}");
        assert_eq!(
            keys(&resolve(&settings, &Cancellation::default()).unwrap()),
            ["new.rs"]
        );
    }

    #[test]
    fn excludes_and_pruned_parents_win_and_missing_literals_are_not_glob_warnings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for path in [
            "src/ok.rs",
            "src/generated/skip.rs",
            "src/local.rs",
            "vendor/lib.rs",
            "node_modules/mod.rs",
            ".env",
            ".env.example",
            ".env.private/leak.rs",
        ] {
            write(root, path, "fixture");
        }
        write(root, "src/.gitignore", "local.rs\n");
        write(root, ".gitignore", "!vendor/\n");
        let flags = [
            "--select",
            "none",
            "--include",
            "**/*.rs",
            "--include",
            "*.rs",
            "--include",
            "**/*.absent",
            "--exclude",
            "vendor/",
            "--exclude",
            "src/generated/",
        ];
        let selected = select(root, &flags).unwrap();
        assert_eq!(keys(&selected), ["src/ok.rs"]);
        assert_eq!(selected.unmatched_globs, ["*.rs", "**/*.absent"]);
        assert_eq!(selected.outcome, Outcome::Complete);
        assert!(message(select(
            root,
            &["--exclude", "vendor/", "--include-file", "vendor/lib.rs"]
        ))
        .contains("--exclude vendor/"));
        assert!(message(select(root, &["--include-file", "src/local.rs"])).contains("local.rs\""));
        assert!(
            message(select(root, &["--include-file", "node_modules/mod.rs"]))
                .contains("smart exclusion")
        );
        assert!(message(select(root, &["--include-file", "missing.rs"])).contains("not discovered"));
        assert!(message(select(root, &["--include-file", "src"])).contains("not a file"));
        assert!(keys(
            &select(
                root,
                &[
                    "--select",
                    "none",
                    "--no-respect-gitignore",
                    "--no-smart-exclusions",
                    "--include-file",
                    "src/local.rs",
                    "--include-file",
                    "node_modules/mod.rs",
                    "--include-file",
                    ".env.example"
                ]
            )
            .unwrap()
        )
        .contains(&".env.example".into()));
        assert!(message(select(
            root,
            &[
                "--no-smart-exclusions",
                "--no-respect-gitignore",
                "--include-file",
                ".env.private/leak.rs"
            ]
        ))
        .contains("protected path"));
        assert!(message(select(root, &["--include", "[broken"])).contains("glob"));
    }

    #[test]
    fn destination_is_classified_before_exclusion_and_auxiliary_identities_are_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "keep.rs", "fn keep() {}");
        write(root, "tags_output.txt", "not a wrapper");
        write(
            root,
            "recipe.toml",
            "version = 1\ndir = '.'\nselect = 'all'\noverview_file = ['overview.rs']",
        );
        write(root, "overview.rs", "user-supplied fixture notes");
        fs::hard_link(root.join("overview.rs"), root.join("alias.rs")).unwrap();
        assert!(message(select(
            root,
            &[
                "--select",
                "none",
                "--exclude",
                "tags_output.txt",
                "--overwrite",
                "external"
            ]
        ))
        .contains("not a replaceable wrapper"));
        write(
            root,
            "tags_output.txt",
            &format!("<fake.rs>\nmissing closing frame\n{FOOTER}"),
        );
        assert!(message(select(root, &[])).contains("not a replaceable wrapper"));
        write(root, "tags_output.txt", FOOTER);
        write(root, "previous.rs", FOOTER);
        write(root, ".cfw-export-interrupted", "unfinished");
        let settings = resolved(&["--config", "recipe.toml"], root);
        let baseline = resolve(&settings, &Cancellation::default()).unwrap();
        assert_eq!(baseline.destination, DestinationEvidence::ExistingWrapper);
        assert_eq!(baseline.outcome, Outcome::Complete);
        assert_eq!(keys(&baseline), ["keep.rs"]);
        for name in [
            "tags_output.txt",
            "previous.rs",
            ".cfw-export-interrupted",
            "recipe.toml",
            "overview.rs",
            "alias.rs",
        ] {
            assert_eq!(
                baseline.entries[&RelativeKey::new(Path::new(name)).unwrap()].reason,
                Reason::Artifact
            );
        }
        let settings = resolved(
            &["--config", "recipe.toml", "--include-file", "alias.rs"],
            root,
        );
        assert!(message(resolve(&settings, &Cancellation::default())).contains("auxiliary input"));
        assert!(
            failure(&["--config", "recipe.toml", "--output", "alias.rs"], root).contains("aliases")
        );
        fs::hard_link(root.join("tags_output.txt"), root.join("output-alias.rs")).unwrap();
        assert!(failure(&["--config", "recipe.toml"], root).contains("hard links"));
    }

    #[test]
    fn partial_discovery_is_distinct_from_intentional_exclusions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "keep.rs", "fn keep() {}");
        write(root, ".gitignore", &"a".repeat(4097));
        write(root, "node_modules/skip.rs", "fixture");
        // Auto can recommend .gitignore as configuration. Narrow selection
        // without disabling discovery of its malformed rule.
        let baseline = select(root, &["--ext", "rs"]).unwrap();
        assert_eq!(keys(&baseline), ["keep.rs"]);
        assert_eq!(baseline.outcome, Outcome::Partial);
        assert_eq!(baseline.counts.pruned_directories, 1);
        assert_eq!(baseline.counts.diagnostics, 1);
        assert_eq!(baseline.diagnostics[0].operation, "parse Git ignore rules");
        assert!(matches!(
            select(root, &["--include-file", "unknown.rs"]),
            Err(Error::Operational(message)) if message.contains("scan was incomplete")
        ));
    }

    #[test]
    fn designated_or_aliased_gitignore_blocks_its_scope_as_incomplete() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "keep.rs", "fn keep() {}");
        write(root, "nested/.gitignore", "ignored.rs\n");
        write(root, "nested/ignored.rs", "fixture");
        for notes in ["nested/.gitignore", "notes.txt"] {
            if notes == "notes.txt" {
                fs::hard_link(root.join("nested/.gitignore"), root.join(notes)).unwrap();
            }
            let result = select(root, &["--select", "all", "--task-file", notes]).unwrap();
            assert_eq!(keys(&result), ["keep.rs"]);
            assert_eq!(result.outcome, Outcome::Partial);
            assert_eq!(result.counts.diagnostics, 1);
            assert_eq!(
                result.diagnostics[0].key.as_ref().unwrap().as_path(),
                Path::new("nested/.gitignore")
            );
            assert_eq!(result.diagnostics[0].error, io::ErrorKind::PermissionDenied);
        }
    }

    #[test]
    fn oversized_wrapper_candidates_are_incomplete_not_verified_or_admitted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "keep.rs", "fn keep() {}");
        let padding = "X".repeat(5 * 1024 * 1024);
        let lookalike = format!("<ordinary without canonical framing\n{padding}\n{FOOTER}");
        let wrapper = format!(
            "<source.rs>\nfixture\n</source.rs>\n\n{FOOTER}\n[Additional Commands]\n\n{padding}\n\n\n"
        );
        assert!(!crate::file_ops::verified_wrapper(lookalike.as_bytes()));
        assert!(crate::file_ops::verified_wrapper(wrapper.as_bytes()));
        assert!(!wrapper[wrapper.len() - 8192..].contains(FOOTER));
        write(root, "lookalike.txt", &lookalike);
        write(root, "wrapper.txt", &wrapper);
        let result = select(root, &["--select", "all"]).unwrap();
        assert_eq!(keys(&result), ["keep.rs"]);
        assert_eq!(result.outcome, Outcome::Partial);
        assert_eq!(result.counts.diagnostics, 2);
        for name in ["lookalike.txt", "wrapper.txt"] {
            let key = RelativeKey::new(Path::new(name)).unwrap();
            assert_eq!(result.entries[&key].state, EntryState::Unreadable);
            assert_eq!(result.entries[&key].reason, Reason::Unreadable);
            assert!(result.diagnostics.iter().any(|diag| {
                diag.key.as_ref() == Some(&key) && diag.error == io::ErrorKind::FileTooLarge
            }));
        }
    }

    #[test]
    fn external_destination_requires_explicit_policy_or_a_complete_wrapper() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "project/main.rs", "fn main() {}");
        write(dir.path(), "external.txt", "ordinary destination");
        let flags = ["--dir", "project", "--output", "external.txt"];
        let classify =
            |args: &[&str]| resolve(&resolved(args, dir.path()), &Cancellation::default());
        assert!(message(classify(&flags)).contains("not a replaceable wrapper"));
        let mut external = flags.to_vec();
        external.extend(["--overwrite", "external"]);
        let baseline = classify(&external).unwrap();
        assert_eq!(
            baseline.destination,
            DestinationEvidence::ExistingExternalOrdinary
        );
        assert_eq!(keys(&baseline), ["main.rs"]);
        assert_eq!(
            fs::read_to_string(dir.path().join("external.txt")).unwrap(),
            "ordinary destination"
        );
        write(dir.path(), "external.txt", FOOTER);
        assert_eq!(
            classify(&flags).unwrap().destination,
            DestinationEvidence::ExistingWrapper
        );
    }

    #[test]
    fn hardlinks_to_protected_source_are_never_admitted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, ".env", "synthetic placeholder");
        fs::hard_link(root.join(".env"), root.join("bypass.rs")).unwrap();
        let baseline = select(root, &["--select", "all"]).unwrap();
        assert!(baseline.selection.is_empty());
        assert_eq!(baseline.outcome, Outcome::Complete);
        assert!(message(select(root, &["--include-file", "bypass.rs"]))
            .contains("may alias a protected path"));
    }

    #[cfg(windows)]
    #[test]
    fn junctions_cannot_supply_source_or_redirect_the_root() {
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        write(&root, "source.rs", "fixture");
        let status = Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J", "alias", "project"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
        let status = Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J", "cycle", "."])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
        assert!(message(select(&root, &["--include-file", "cycle/source.rs"])).contains("link"));
        let settings = resolved(&["--dir", "alias"], dir.path());
        assert!(matches!(
            resolve(&settings, &Cancellation::default()),
            Err(Error::Operational(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_subtrees_and_root_aliases_are_not_followed() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        write(&root, "source.rs", "fixture");
        symlink(&root, root.join("cycle")).unwrap();
        symlink(&root, dir.path().join("alias")).unwrap();
        assert!(message(select(&root, &["--include-file", "cycle/source.rs"])).contains("link"));
        let settings = resolved(&["--dir", "alias"], dir.path());
        assert!(matches!(
            resolve(&settings, &Cancellation::default()),
            Err(Error::Operational(_))
        ));
    }
}
