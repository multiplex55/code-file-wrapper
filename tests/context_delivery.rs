use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn cli(root: &Path, args: &[&str]) -> (i32, Value, String) {
    cli_at(root, args)
}

fn cli_at(cwd: &Path, args: &[&str]) -> (i32, Value, String) {
    let result = Command::new(env!("CARGO_BIN_EXE_code-file-wrapper"))
        .current_dir(cwd)
        .arg("context")
        .args(args)
        .output()
        .unwrap();
    let text = String::from_utf8(result.stdout).unwrap();
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert_eq!(
        text.lines().count(),
        1,
        "expected one JSON result: {args:?}: {stderr}"
    );
    let report: Value =
        serde_json::from_str(&text).expect("valid report and no progress on stdout");
    assert_eq!(report["schema_version"], 1);
    (result.status.code().unwrap(), report, stderr)
}

fn legacy_cli(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_code-file-wrapper"))
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap()
}

fn has_source_frame(package: &str, path: &Path) -> bool {
    let key = path
        .to_str()
        .expect("synthetic root-relative path is UTF-8");
    let key = serde_json::to_string(key).unwrap();
    package.contains(&format!("[Source: {key} "))
}

#[test]
fn context_dry_run_is_read_only_and_default_ai_text_is_repeatable() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    fs::create_dir(cwd.join("Source café !")).unwrap();
    fs::write(cwd.join("Source café !/lib.rs"), "fn fixture() {}").unwrap();
    let recipe = "version = 1\ndir = 'Source café !'\noutput = 'Result café !.txt'\nfile_type = ['Rust']\nreport = 'json'\n";
    fs::write(cwd.join("Recipe.toml"), recipe).unwrap();
    let (code, plan, stderr) = cli(cwd, &["--config", "Recipe.toml", "--dry-run", "--verbose"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(plan["status"], "planned");
    assert_eq!(plan["selection"]["verification"], "plan_only");
    assert_eq!(plan["published"], false);
    assert!(plan["counts"]["package_bytes"].is_null());
    assert!(stderr.contains("Resolving context selection"));
    assert_eq!(fs::read_to_string(cwd.join("Recipe.toml")).unwrap(), recipe);
    assert_eq!(cwd.read_dir().unwrap().count(), 2);
    assert_eq!(cwd.join("Source café !").read_dir().unwrap().count(), 1);
    let output = cwd.join("Result café !.txt");
    let (code, saved, stderr) = cli(cwd, &["--config", "Recipe.toml"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(saved["published"], true);
    let original = fs::read_to_string(&output).unwrap();
    assert!(original.starts_with("[Code File Wrapper AI Context v2]\n"));
    assert_eq!(cli(cwd, &["--config", "Recipe.toml"]).0, 0);
    assert_eq!(fs::read_to_string(output).unwrap(), original);
}

#[test]
fn context_config_refreshes_inputs_from_any_cwd_and_matches_direct_flags() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let recipe_dir = base.join("recipe files");
    let project = base.join("source café !");
    let launch_a = base.join("caller one");
    let launch_b = base.join("caller two");
    let config_output_dir = recipe_dir.join("exports");
    let direct_output_dir = base.join("direct exports");
    fs::create_dir_all(&recipe_dir).unwrap();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::create_dir_all(&launch_a).unwrap();
    fs::create_dir_all(&launch_b).unwrap();
    fs::create_dir_all(&config_output_dir).unwrap();
    fs::create_dir_all(&direct_output_dir).unwrap();
    let config_output_dir = fs::canonicalize(config_output_dir).unwrap();
    let direct_output_dir = fs::canonicalize(direct_output_dir).unwrap();

    fs::write(
        project.join("src/lib.rs"),
        "pub fn old_api() -> &'static str { \"OLD_SOURCE_TOKEN\" }\n",
    )
    .unwrap();
    fs::write(
        project.join("src/stale.rs"),
        "pub fn stale_api() { const STALE_TOKEN: &str = \"STALE_SOURCE_TOKEN\"; }\n",
    )
    .unwrap();
    fs::write(project.join("README.md"), "README_INITIAL_TOKEN\n").unwrap();
    fs::write(recipe_dir.join("overview.txt"), "OVERVIEW_INITIAL_TOKEN\n").unwrap();
    fs::write(recipe_dir.join("task.txt"), "TASK_INITIAL_TOKEN\n").unwrap();

    let config = recipe_dir.join("context.toml");
    fs::write(
        &config,
        concat!(
            "version = 1\n",
            "dir = '../source café !'\n",
            "output = 'exports/config-package.txt'\n",
            "select = 'all'\n",
            "summary = 'disabled'\n",
            "overview_file = ['overview.txt']\n",
            "task_file = 'task.txt'\n",
            "report = 'json'\n",
            "quiet = true\n",
        ),
    )
    .unwrap();

    let config_arg = config.to_str().unwrap();
    let (code, first_report, stderr) = cli_at(&launch_a, &["--config", config_arg]);
    assert_eq!(code, 0, "{stderr}: {first_report}");
    assert_eq!(first_report["status"], "saved");
    assert_eq!(first_report["published"], true);
    let config_output = config_output_dir.join("config-package.txt");
    assert_eq!(
        PathBuf::from(first_report["output_path"].as_str().unwrap()),
        config_output
    );
    assert!(config_output.is_absolute());
    let first = fs::read(&config_output).unwrap();
    let first_text = String::from_utf8(first.clone()).unwrap();
    assert!(first_text.starts_with("[Code File Wrapper AI Context v2]\n"));
    assert!(first_text.contains("OLD_SOURCE_TOKEN"));
    assert!(first_text.contains("STALE_SOURCE_TOKEN"));
    assert!(first_text.contains("OVERVIEW_INITIAL_TOKEN"));
    assert!(first_text.contains("TASK_INITIAL_TOKEN"));

    let (code, second_report, stderr) = cli_at(&launch_b, &["--config", config_arg]);
    assert_eq!(code, 0, "{stderr}: {second_report}");
    assert_eq!(fs::read(&config_output).unwrap(), first);

    fs::write(
        project.join("src/lib.rs"),
        "pub fn refreshed_api() -> &'static str { \"FRESH_SOURCE_TOKEN\" }\n",
    )
    .unwrap();
    fs::remove_file(project.join("src/stale.rs")).unwrap();
    fs::write(
        project.join("src/new.rs"),
        "pub fn added_api() { const ADDED_TOKEN: &str = \"NEW_SOURCE_TOKEN\"; }\n",
    )
    .unwrap();
    fs::write(project.join("README.md"), "README_REFRESHED_TOKEN\n").unwrap();
    fs::write(
        recipe_dir.join("overview.txt"),
        "OVERVIEW_REFRESHED_TOKEN\n",
    )
    .unwrap();
    fs::write(recipe_dir.join("task.txt"), "TASK_REFRESHED_TOKEN\n").unwrap();

    let (code, refreshed_report, stderr) = cli_at(&launch_b, &["--config", config_arg]);
    assert_eq!(code, 0, "{stderr}: {refreshed_report}");
    assert_eq!(refreshed_report["status"], "saved");
    assert_eq!(
        Path::new(refreshed_report["output_path"].as_str().unwrap()),
        config_output
    );
    let refreshed = fs::read(&config_output).unwrap();
    let refreshed_text = String::from_utf8(refreshed.clone()).unwrap();
    assert!(refreshed_text.contains("FRESH_SOURCE_TOKEN"));
    assert!(refreshed_text.contains("NEW_SOURCE_TOKEN"));
    assert!(refreshed_text.contains("README_REFRESHED_TOKEN"));
    assert!(refreshed_text.contains("OVERVIEW_REFRESHED_TOKEN"));
    assert!(refreshed_text.contains("TASK_REFRESHED_TOKEN"));
    for stale in [
        "OLD_SOURCE_TOKEN",
        "STALE_SOURCE_TOKEN",
        "README_INITIAL_TOKEN",
        "OVERVIEW_INITIAL_TOKEN",
        "TASK_INITIAL_TOKEN",
    ] {
        assert!(
            !refreshed_text.contains(stale),
            "stale data remained: {stale}"
        );
    }
    assert!(!has_source_frame(
        &refreshed_text,
        Path::new("src").join("stale.rs").as_path()
    ));

    let (code, repeated_report, stderr) = cli_at(&launch_a, &["--config", config_arg]);
    assert_eq!(code, 0, "{stderr}: {repeated_report}");
    assert_eq!(fs::read(&config_output).unwrap(), refreshed);

    let direct_output = direct_output_dir.join("direct-package.txt");
    let project_arg = project.to_str().unwrap();
    let direct_output_arg = direct_output.to_str().unwrap();
    let overview_arg = recipe_dir.join("overview.txt");
    let overview_arg = overview_arg.to_str().unwrap();
    let task_arg = recipe_dir.join("task.txt");
    let task_arg = task_arg.to_str().unwrap();
    let direct_args = [
        "--dir",
        project_arg,
        "--output",
        direct_output_arg,
        "--select",
        "all",
        "--summary",
        "disabled",
        "--overview-file",
        overview_arg,
        "--task-file",
        task_arg,
        "--report",
        "json",
        "--quiet",
    ];
    let (code, direct_report, stderr) = cli_at(&launch_b, &direct_args);
    assert_eq!(code, 0, "{stderr}: {direct_report}");
    assert_eq!(direct_report["status"], "saved");
    let reported_direct_path = Path::new(direct_report["output_path"].as_str().unwrap());
    assert!(reported_direct_path.is_absolute());
    assert_eq!(reported_direct_path, direct_output);
    assert_eq!(fs::read(direct_output).unwrap(), refreshed);

    assert!(!launch_a.join("filetypes.json").exists());
    assert!(!launch_a.join("presets.json").exists());
    assert!(!launch_b.join("filetypes.json").exists());
    assert!(!launch_b.join("presets.json").exists());
}

#[test]
fn context_json_exit_codes_report_publication_and_preserve_previous_output() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    fs::create_dir(cwd.join("project")).unwrap();
    fs::write(cwd.join("project/valid.rs"), "pub fn valid() {}\n").unwrap();
    let base = [
        "--dir",
        "project",
        "--output",
        "result.txt",
        "--select",
        "all",
        "--summary",
        "disabled",
        "--report",
        "json",
        "--quiet",
    ];

    let (code, saved, stderr) = cli(cwd, &base);
    assert_eq!(code, 0, "{stderr}: {saved}");
    assert_eq!(saved["status"], "saved");
    assert_eq!(saved["published"], true);
    assert_eq!(saved["complete"], true);
    let output = cwd.join("result.txt");
    let previous = fs::read(&output).unwrap();

    fs::write(cwd.join("project/invalid.rs"), [0xff]).unwrap();
    let (code, strict, stderr) = cli(cwd, &base);
    assert_eq!(code, 1, "{stderr}: {strict}");
    assert_eq!(strict["status"], "failed");
    assert_eq!(strict["published"], false);
    assert!(!strict["errors"].as_array().unwrap().is_empty());
    assert_eq!(fs::read(&output).unwrap(), previous);

    let partial_args = [base.as_slice(), &["--allow-partial"]].concat();
    let (code, partial, stderr) = cli(cwd, &partial_args);
    assert_eq!(code, 3, "{stderr}: {partial}");
    assert_eq!(partial["status"], "partial");
    assert_eq!(partial["published"], true);
    assert_eq!(partial["complete"], false);
    let partial_bytes = fs::read(&output).unwrap();
    let partial_text = String::from_utf8(partial_bytes.clone()).unwrap();
    assert!(partial_text.contains("pub fn valid() {}"));
    assert!(!has_source_frame(&partial_text, Path::new("invalid.rs")));

    let invalid_args = [base.as_slice(), &["--include-file", "missing.rs"]].concat();
    let (code, invalid, stderr) = cli(cwd, &invalid_args);
    assert_eq!(code, 2, "{stderr}: {invalid}");
    assert_eq!(invalid["status"], "invalid");
    assert_eq!(invalid["published"], false);
    assert!(!invalid["errors"].as_array().unwrap().is_empty());
    assert_eq!(fs::read(&output).unwrap(), partial_bytes);
}

#[test]
fn context_upgrades_in_root_wrapper_and_excludes_previous_packages() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    fs::create_dir(cwd.join("project")).unwrap();
    fs::write(cwd.join("project/lib.rs"), "fn before() {}").unwrap();
    let base = [
        "--dir", "project", "--report", "json", "--quiet", "--select", "all",
    ];
    let run_at = |output: &str, extra: &[&str]| {
        cli(
            cwd,
            &[base.as_slice(), &["--output", output], extra].concat(),
        )
    };
    let run = |extra: &[&str]| run_at("project/out.txt", extra);
    assert_eq!(run(&["--format", "tagged"]).0, 0);
    assert_eq!(run(&[]).0, 0);
    let output = cwd.join("project/out.txt");
    fs::copy(&output, cwd.join("project/other.rs")).unwrap();
    fs::write(
        cwd.join("project/lib.rs"),
        "// mentions [Code File Wrapper AI Context v2]\nfn fresh() {}",
    )
    .unwrap();
    let (code, result, stderr) = run(&[]);
    assert_eq!(code, 0, "{stderr}: {result}");
    let text = fs::read_to_string(&output).unwrap();
    assert!(text.contains("fn fresh()"));
    assert!(!text.contains("fn before()") && !text.contains("[Source: \"other.rs\""));
    assert!(!text.contains("[Source: \"out.txt\""));

    let marker = "[Code File Wrapper AI Context v2]\n";
    fs::write(&output, marker).unwrap();
    assert_eq!(run(&[]).0, 2);
    assert_eq!(fs::read_to_string(output).unwrap(), marker);
    for protected in ["project/.gitignore", "project/.env"] {
        fs::write(cwd.join(protected), marker).unwrap();
        assert_eq!(run_at(protected, &[]).0, 2);
        assert_eq!(fs::read_to_string(cwd.join(protected)).unwrap(), marker);
    }
}

#[test]
fn context_ai_text_repeats_fallbacks_transforms_and_detailed_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    fs::create_dir(cwd.join("project")).unwrap();
    fs::write(
        cwd.join("project/lib.rs"),
        "pub fn needle() { 1; }\nfn private() {}\n",
    )
    .unwrap();
    fs::write(cwd.join("project/web.js"), "const needle = 1;\n").unwrap();
    fs::write(
        cwd.join("project/Cargo.toml"),
        "[dependencies]\nexample = '1'\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        cli(
            cwd,
            &[
                &[
                    "--dir",
                    "project",
                    "--report",
                    "json",
                    "--quiet",
                    "--select",
                    "all",
                    "--summary",
                    "detailed",
                    "--line-numbers",
                ][..],
                args,
            ]
            .concat(),
        )
    };
    for args in [
        &["--detail", "public-interface"][..],
        &[
            "--detail",
            "full",
            "--search",
            "needle",
            "--search-action",
            "replace",
            "--search-coverage",
            "excerpts",
            "--excerpt-radius",
            "0",
        ][..],
        &["--detail", "path-only"][..],
    ] {
        let (code, report, stderr) = run(args);
        assert_eq!(code, 0, "{stderr}: {report}");
        let previous = fs::read(cwd.join("tags_output.txt")).unwrap();
        let (code, report, stderr) = run(args);
        assert_eq!(code, 0, "{stderr}: {report}");
        assert_eq!(fs::read(cwd.join("tags_output.txt")).unwrap(), previous);
        if args == ["--detail", "public-interface"] {
            let destination = cwd.join("tags_output.txt");
            let original = String::from_utf8(previous).unwrap();
            let malformed = original.replacen("[Omitted: ", "[OmittEd: ", 1);
            assert_ne!(malformed, original);
            fs::write(&destination, &malformed).unwrap();
            assert_eq!(run(args).0, 2);
            assert_eq!(fs::read_to_string(&destination).unwrap(), malformed);
            fs::write(&destination, original).unwrap();
        }
    }
}

#[test]
fn context_ai_text_compact_rejects_impossible_whole_file_but_repeats_cut_only_excerpt() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    fs::create_dir(cwd.join("project")).unwrap();
    fs::write(
        cwd.join("project/lib.rs"),
        "fn first() {}\n \nfn second() {}\n",
    )
    .unwrap();
    let base = [
        "--dir",
        "project",
        "--report",
        "json",
        "--quiet",
        "--select",
        "all",
        "--summary",
        "disabled",
        "--detail",
        "compact",
    ];
    let run = |extra: &[&str]| cli(cwd, &[base.as_slice(), extra].concat());
    let (code, report, stderr) = run(&[]);
    assert_eq!(code, 0, "{stderr}: {report}");
    let output = cwd.join("tags_output.txt");
    let original = fs::read_to_string(&output).unwrap();
    let start = original.find("[Source: ").unwrap();
    let end = original[start..].find("\n[End Source]\n").unwrap() + start;
    let cut = "[Omitted: 1 1 2 lf blank lines between Rust items]\n";
    let delivery = original[end..]
        .replace("\"source_bytes\":29", "\"source_bytes\":0")
        .replace("\"source_lines\":2", "\"source_lines\":0");
    assert!(delivery.contains("\"omitted_bytes\":2"));
    assert!(delivery.contains("\"source_bytes\":0,\"source_lines\":0"));
    let forged = format!(
        "{}[Source: \"lib.rs\" {}]\n{cut}{delivery}",
        &original[..start],
        cut.len()
    );
    fs::write(&output, &forged).unwrap();
    let (code, report, _) = run(&[]);
    assert_eq!(code, 2);
    assert_eq!(report["published"], false);
    assert_eq!(fs::read_to_string(&output).unwrap(), forged);

    fs::write(&output, original).unwrap();
    let excerpts = [
        "--search",
        "^ +$",
        "--search-mode",
        "regex",
        "--search-action",
        "replace",
        "--search-coverage",
        "excerpts",
        "--excerpt-radius",
        "0",
    ];
    let (code, report, stderr) = run(&excerpts);
    assert_eq!(code, 0, "{stderr}: {report}");
    let excerpt = fs::read_to_string(&output).unwrap();
    assert!(excerpt.contains(
        "[Excerpt: 2 2]\n[Omitted: 2 2 2 lf blank lines between Rust items]\n[End Excerpt]\n"
    ));
    assert_eq!(run(&excerpts).0, 0);
    assert_eq!(fs::read_to_string(output).unwrap(), excerpt);
}

#[test]
fn context_no_match_never_and_auxiliary_alias_preserve_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    fs::create_dir(cwd.join("project")).unwrap();
    fs::write(cwd.join("project/lib.rs"), "fn fixture() {}").unwrap();
    let base = [
        "--dir", "project", "--format", "tagged", "--report", "json", "--quiet",
    ];
    let run = |extra: &[&str]| cli(cwd, &[base.as_slice(), extra].concat());
    let (code, saved, stderr) = run(&[]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(saved["published"], true);
    let output = cwd.join("tags_output.txt");
    assert_eq!(saved["counts"]["written_bodies"], 1);
    assert_eq!(
        saved["counts"]["package_bytes"],
        fs::metadata(&output).unwrap().len()
    );
    let previous = fs::read(&output).unwrap();
    assert!(stderr.is_empty());
    let (code, no_match, _) = run(&["--search", "not present", "--search-action", "replace"]);
    assert_eq!(code, 1);
    assert_eq!(no_match["published"], false);
    assert_eq!(fs::read(&output).unwrap(), previous);
    assert_eq!(run(&["--overwrite", "never", "--allow-partial"]).0, 2);
    assert_eq!(fs::read(&output).unwrap(), previous);
    let config = cwd.join("recipe.toml");
    fs::write(&config, "version=1\n").unwrap();
    let alias = cwd.join("alias.txt");
    fs::hard_link(&config, &alias).unwrap();
    let (code, alias_error, _) = run(&[
        "--config",
        "recipe.toml",
        "--output",
        "alias.txt",
        "--overwrite",
        "external",
        "--allow-partial",
    ]);
    assert_eq!(code, 2);
    assert_eq!(alias_error["published"], false);
    assert_eq!(fs::read_to_string(&config).unwrap(), "version=1\n");
    assert_eq!(fs::read_to_string(&alias).unwrap(), "version=1\n");
    let (code, error, _) = run(&["--output", "missing/child.txt", "--dry-run"]);
    assert_eq!(code, 2);
    assert_eq!(error["published"], false);
    assert!(!cwd.join("missing").exists());
}

#[test]
fn legacy_run_keeps_golden_bytes_and_legacy_return_codes() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    let project = cwd.join("project");
    fs::create_dir_all(project.join("target")).unwrap();
    fs::write(project.join("a.rs"), "fn alpha() {}").unwrap();
    fs::write(project.join("z.rs"), "pub fn omega() { /* π */ }").unwrap();
    fs::write(
        project.join("target/ignored.rs"),
        "fn should_not_appear() {}",
    )
    .unwrap();
    fs::write(
        project.join("UPPER.RS"),
        "fn upper_extension_is_not_selected() {}",
    )
    .unwrap();
    fs::write(
        cwd.join("filetypes.json"),
        r#"[{"name":"Rust","extensions":["rs"]}]"#,
    )
    .unwrap();
    let presets = r#"[{"name":"Compatibility","text":" legacy preset "}]"#;
    fs::write(cwd.join("presets.json"), presets).unwrap();
    fs::write(cwd.join("commands.txt"), "from file").unwrap();

    let args = [
        "run",
        "--dir",
        "project",
        "--ext",
        "rs",
        "--recursive",
        "--ignore",
        "target",
        "--output",
        "legacy-output.txt",
        "--preset",
        "Compatibility",
        "--additional-file",
        "commands.txt",
        "--additional",
        "inline",
    ];
    let success = legacy_cli(cwd, &args);
    assert_eq!(success.status.code(), Some(0));
    let output = cwd.join("legacy-output.txt");
    let expected = include_bytes!("fixtures/legacy-cli-output-v1.txt");
    let actual = fs::read(&output).unwrap();
    assert_eq!(actual, expected);
    assert!(!actual
        .windows(b"should_not_appear".len())
        .any(|window| window == b"should_not_appear"));
    assert_eq!(
        fs::read_to_string(cwd.join("presets.json")).unwrap(),
        presets
    );
    assert!(!cwd.join("profiles.json").exists());
    assert!(!cwd.join("tags_output.txt").exists());

    let repeated = legacy_cli(cwd, &args);
    assert_eq!(repeated.status.code(), Some(0));
    assert_eq!(fs::read(&output).unwrap(), expected);

    fs::create_dir(cwd.join("no matches")).unwrap();
    fs::write(
        cwd.join("no matches/UPPER.RS"),
        "not selected by lowercase rs",
    )
    .unwrap();
    let no_match = legacy_cli(
        cwd,
        &[
            "run",
            "--dir",
            "no matches",
            "--ext",
            "rs",
            "--output",
            "footer-only.txt",
        ],
    );
    assert_eq!(no_match.status.code(), Some(0));
    assert_eq!(
        fs::read(cwd.join("footer-only.txt")).unwrap(),
        include_bytes!("fixtures/legacy-footer-v1.txt")
    );

    let failure = legacy_cli(
        cwd,
        &[
            "run",
            "--dir",
            "missing project",
            "--ext",
            "rs",
            "--output",
            "failed.txt",
        ],
    );
    assert_eq!(failure.status.code(), Some(1));
    assert!(!cwd.join("failed.txt").exists());
    assert_eq!(
        fs::read_to_string(cwd.join("filetypes.json")).unwrap(),
        r#"[{"name":"Rust","extensions":["rs"]}]"#
    );
}

#[test]
fn shipped_cli_help_option_inventory_toml_and_read_only_lists_are_consistent() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cli_dir = manifest.join("examples/cli");
    let reference = fs::read_to_string(manifest.join("docs/CLI_REFERENCE.md")).unwrap();
    let all_options = fs::read_to_string(cli_dir.join("wrap-all-options.bat")).unwrap();
    let config_launcher = fs::read_to_string(cli_dir.join("wrap-from-config.bat")).unwrap();
    for script in [
        "wrap-project.bat",
        "wrap-all-options.bat",
        "wrap-from-config.bat",
        "wrap-rust.bat",
        "wrap-web.bat",
        "wrap-focused-search.bat",
    ] {
        assert!(cli_dir.join(script).is_file(), "missing {script}");
    }

    let recipe_text = fs::read_to_string(cli_dir.join("context.example.toml")).unwrap();
    let recipe: toml::Value = toml::from_str(&recipe_text).expect("valid version-1 example TOML");
    let recipe_keys: BTreeSet<_> = recipe
        .as_table()
        .expect("recipe is a TOML table")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(recipe_keys.len(), 54);
    for key in &recipe_keys {
        assert!(reference.contains(key), "reference omits TOML key {key}");
    }

    let help = Command::new(env!("CARGO_BIN_EXE_code-file-wrapper"))
        .current_dir(cwd)
        .args(["context", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help_text = String::from_utf8(help.stdout).unwrap();
    let mut help_options = BTreeSet::new();
    for line in help_text.lines() {
        let line = line.trim_start();
        if !line.starts_with('-') {
            continue;
        }
        for field in line.split_whitespace() {
            let field = field.trim_end_matches(',');
            if field.starts_with("--") {
                help_options.insert(field.to_owned());
            } else if !field.starts_with('-') {
                break;
            }
        }
    }
    help_options.remove("--help");
    assert_eq!(help_options.len(), 64, "{help_text}");
    for flag in &help_options {
        assert!(
            reference.contains(flag),
            "reference omits CLI option {flag}"
        );
        match flag.as_str() {
            "--config" => assert!(config_launcher.contains(flag)),
            "--list-file-types" => {
                assert!(reference.contains("context --list-file-types"));
            }
            _ => assert!(
                all_options.contains(flag),
                "all-options recipe omits {flag}"
            ),
        }
    }

    let templates = Command::new(env!("CARGO_BIN_EXE_code-file-wrapper"))
        .current_dir(cwd)
        .arg("list-templates")
        .output()
        .unwrap();
    assert!(templates.status.success());
    let template_output = String::from_utf8(templates.stdout).unwrap();
    let ids: BTreeSet<_> = template_output
        .lines()
        .map(|line| line.split('\t').next().unwrap())
        .collect();
    assert_eq!(ids.len(), 12);
    assert_eq!(template_output.lines().count(), 12);
    for id in ids {
        assert!(reference.contains(id), "reference omits template ID {id}");
    }

    let groups = Command::new(env!("CARGO_BIN_EXE_code-file-wrapper"))
        .current_dir(cwd)
        .args(["context", "--list-file-types"])
        .output()
        .unwrap();
    assert!(groups.status.success());
    assert!(String::from_utf8(groups.stdout).unwrap().contains("Rust"));
    assert_eq!(
        fs::read_dir(cwd).unwrap().count(),
        0,
        "help/list wrote files"
    );
    let cleanup = cwd.to_path_buf();
    drop(temp);
    assert!(!cleanup.exists(), "temporary verification directory leaked");
}
