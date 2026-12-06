use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn cli(root: &Path, args: &[&str]) -> (i32, Value, String) {
    let result = Command::new(env!("CARGO_BIN_EXE_code-file-wrapper"))
        .current_dir(root)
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
