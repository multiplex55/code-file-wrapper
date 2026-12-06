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
    assert_eq!(text.lines().count(), 1, "expected one JSON result");
    let report: Value =
        serde_json::from_str(&text).expect("valid report and no progress on stdout");
    assert_eq!(report["schema_version"], 1);
    (
        result.status.code().unwrap(),
        report,
        String::from_utf8(result.stderr).unwrap(),
    )
}

#[test]
fn context_dry_run_and_default_format_gate_do_not_write_any_files() {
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
    let (code, rejected, _) = cli(cwd, &["--config", "Recipe.toml"]);
    assert_eq!(code, 2);
    assert_eq!(rejected["published"], false);
    assert!(rejected["errors"][0]
        .as_str()
        .unwrap()
        .contains("no fallback"));
    assert_eq!(fs::read_to_string(cwd.join("Recipe.toml")).unwrap(), recipe);
    assert_eq!(cwd.read_dir().unwrap().count(), 2);
    assert_eq!(cwd.join("Source café !").read_dir().unwrap().count(), 1);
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
