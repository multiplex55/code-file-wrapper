#![cfg(windows)]

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn copy_tree(source: &Path, destination: &Path) -> io::Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = destination.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target)?;
        } else {
            return Err(io::Error::other(format!(
                "unexpected non-file example asset: {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

fn run_batch(script: &Path, cwd: &Path) -> io::Result<Output> {
    Command::new("cmd.exe")
        .args(["/d", "/v:off", "/c", "call"])
        .arg(script)
        .current_dir(cwd)
        .env("ERRORLEVEL", "73")
        .output()
}

fn assert_code(output: &Output, expected: i32, script: &Path) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "{} returned the wrong errorlevel\nstdout:\n{}\nstderr:\n{}",
        script.display(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

fn assert_selected_count(output: &Output, expected: u64) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let counts = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Counts: "))
        .expect("focused-search dry-run should report its plan counts");
    let counts: serde_json::Value =
        serde_json::from_str(counts).expect("human report contains JSON counts");
    assert_eq!(
        counts["selected"].as_u64(),
        Some(expected),
        "unexpected focused-search selection in output:\n{stdout}"
    );
}

fn has_source_frame(package: &str, path: &Path) -> bool {
    let key = path
        .to_str()
        .expect("synthetic root-relative path is UTF-8");
    let key = serde_json::to_string(key).unwrap();
    package.contains(&format!("[Source: {key} "))
}

fn assert_source_frame(package: &str, path: &Path) {
    assert!(
        has_source_frame(package, path),
        "missing source frame for {path:?}"
    );
}

fn assert_successful_package(path: &Path, source: &Path) -> io::Result<Vec<u8>> {
    let bytes = fs::read(path)?;
    let text = std::str::from_utf8(&bytes).expect("AI text package is UTF-8");
    assert!(text.starts_with("[Code File Wrapper AI Context v2]\n"));
    assert_source_frame(text, source);
    Ok(bytes)
}

#[test]
fn six_shipped_batch_recipes_run_and_refresh_in_cmd_with_special_paths() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let cleanup_path = temp.path().to_owned();
    let sandbox = temp.path().join("M4-B 100% ! & (synthetic) café");
    let examples = sandbox.join("examples").join("cli");
    let source_examples = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/cli");
    copy_tree(&source_examples, &examples)?;

    let executable = sandbox
        .join("target")
        .join("debug")
        .join("code-file-wrapper.exe");
    fs::create_dir_all(executable.parent().unwrap())?;
    fs::copy(env!("CARGO_BIN_EXE_code-file-wrapper"), &executable)?;

    let project = examples.join("fixture with spaces");
    let exports = examples.join("exports with spaces");
    let caller_a = sandbox.join("caller one % ! & café");
    let caller_b = sandbox.join("caller two % ! & café");
    fs::create_dir_all(&exports)?;
    fs::create_dir_all(&caller_a)?;
    fs::create_dir_all(&caller_b)?;

    let config_path = examples.join("context.example.toml");
    let config_before = fs::read(&config_path)?;
    let lib_path = project.join("src").join("lib.rs");
    let lib_before = fs::read(&lib_path)?;
    let overview_path = examples.join("project overview.txt");
    let task_path = examples.join("task-instructions.txt");
    let overview_before = fs::read(&overview_path)?;
    let task_before = fs::read(&task_path)?;

    let scripts = [
        "wrap-project.bat",
        "wrap-all-options.bat",
        "wrap-from-config.bat",
        "wrap-rust.bat",
        "wrap-web.bat",
        "wrap-focused-search.bat",
    ];
    for name in scripts {
        let script = examples.join(name);
        assert!(script.is_file(), "missing shipped script {name}");
        let output = run_batch(&script, &caller_a)?;
        assert_code(&output, 0, &script);
        if name == "wrap-focused-search.bat" {
            assert_selected_count(&output, 1);
        }
    }

    let simple = exports.join("project-context.txt");
    let simple_bytes =
        assert_successful_package(&simple, Path::new("src").join("lib.rs").as_path())?;
    let all_options = exports.join("all-options.txt");
    let all_text = String::from_utf8(assert_successful_package(
        &all_options,
        Path::new("src").join("lib.rs").as_path(),
    )?)
    .unwrap();
    assert!(all_text.contains("Synthetic example only."));
    assert!(all_text.contains("The explanation must identify"));

    let config_output = exports.join("config-package.txt");
    let config_bytes = assert_successful_package(
        &config_output,
        Path::new("docs").join("naïve note.md").as_path(),
    )?;
    let config_text = String::from_utf8(config_bytes.clone()).unwrap();
    assert!(config_text.contains("Synthetic example only."));
    assert!(config_text.contains("Explain the selected source"));

    let rust_text = String::from_utf8(assert_successful_package(
        &exports.join("rust-context.txt"),
        Path::new("src").join("lib.rs").as_path(),
    )?)
    .unwrap();
    assert_source_frame(&rust_text, Path::new("Cargo.toml"));
    assert_source_frame(&rust_text, Path::new("LICENSE"));

    let web_text = String::from_utf8(assert_successful_package(
        &exports.join("web-context.txt"),
        Path::new("web").join("src").join("app.ts").as_path(),
    )?)
    .unwrap();
    assert_source_frame(&web_text, Path::new("web").join("index.html").as_path());
    assert_source_frame(&web_text, Path::new("web").join("package.json").as_path());
    assert!(!has_source_frame(
        &web_text,
        Path::new("src").join("lib.rs").as_path()
    ));
    assert!(
        !exports.join("focused-search.txt").exists(),
        "the default focused-search dry-run published an output"
    );
    assert_eq!(fs::read(&config_path)?, config_before);
    assert_eq!(fs::read(&lib_path)?, lib_before);
    assert_eq!(fs::read(&overview_path)?, overview_before);
    assert_eq!(fs::read(&task_path)?, task_before);

    let simple_script = examples.join("wrap-project.bat");
    let repeat = run_batch(&simple_script, &caller_b)?;
    assert_code(&repeat, 0, &simple_script);
    assert_eq!(fs::read(&simple)?, simple_bytes);

    // A prior valid package with a source-like extension must remain metadata,
    // not become another source frame during the next configured refresh.
    let archived_package = project.join("src").join("previous-export.rs");
    fs::write(&archived_package, &config_bytes)?;
    fs::write(
        &lib_path,
        "pub fn refreshed_source() -> &'static str { \"FRESH_SOURCE_TOKEN\" }\n",
    )?;
    fs::write(
        project.join("src").join("new.rs"),
        "pub fn added_greeting() { const NEW_TOKEN: &str = \"NEW_SOURCE_TOKEN\"; }\n",
    )?;
    fs::remove_file(project.join("docs").join("overview.md"))?;
    fs::write(&overview_path, "OVERVIEW_REFRESHED_TOKEN\n")?;
    fs::write(&task_path, "TASK_REFRESHED_TOKEN\n")?;

    let config_script = examples.join("wrap-from-config.bat");
    let refreshed_run = run_batch(&config_script, &caller_b)?;
    assert_code(&refreshed_run, 0, &config_script);
    let refreshed = fs::read(&config_output)?;
    let refreshed_text = std::str::from_utf8(&refreshed).unwrap();
    assert!(refreshed_text.contains("FRESH_SOURCE_TOKEN"));
    assert!(refreshed_text.contains("NEW_SOURCE_TOKEN"));
    assert!(refreshed_text.contains("OVERVIEW_REFRESHED_TOKEN"));
    assert!(refreshed_text.contains("TASK_REFRESHED_TOKEN"));
    assert!(!refreshed_text.contains("Hello, {name}!"));
    assert!(!refreshed_text.contains("Synthetic architecture note"));
    assert!(!has_source_frame(
        refreshed_text,
        Path::new("docs").join("overview.md").as_path()
    ));
    assert!(!has_source_frame(
        refreshed_text,
        Path::new("src").join("previous-export.rs").as_path()
    ));
    assert_eq!(fs::read(&archived_package)?, config_bytes);
    assert_eq!(fs::read(&config_path)?, config_before);

    let deterministic_run = run_batch(&config_script, &caller_a)?;
    assert_code(&deterministic_run, 0, &config_script);
    assert_eq!(fs::read(&config_output)?, refreshed);

    // The full flag recipe must preserve an ordinary strict failure and return
    // code 1; the documented partial toggle then publishes and returns 3.
    let all_script = examples.join("wrap-all-options.bat");
    let all_output_before = fs::read(&all_options)?;
    fs::write(
        project.join("src").join("invalid.rs"),
        b"BAD_BODY_BEFORE_INVALID_UTF8_\xff",
    )?;
    let strict_failure = run_batch(&all_script, &caller_b)?;
    assert_code(&strict_failure, 1, &all_script);
    assert_eq!(fs::read(&all_options)?, all_output_before);

    let all_script_text = fs::read_to_string(&all_script)?;
    let partial_script_text =
        all_script_text.replace("set \"ALLOW_PARTIAL=0\"", "set \"ALLOW_PARTIAL=1\"");
    assert_ne!(
        partial_script_text, all_script_text,
        "partial toggle was not found"
    );
    fs::write(&all_script, partial_script_text)?;
    let partial_run = run_batch(&all_script, &caller_a)?;
    assert_code(&partial_run, 3, &all_script);
    let partial_package = fs::read(&all_options)?;
    assert_ne!(partial_package, all_output_before);
    assert!(!partial_package
        .windows(b"BAD_BODY_BEFORE".len())
        .any(|window| window == b"BAD_BODY_BEFORE"));

    // An invalid recipe is a CLI validation failure and the batch wrapper must
    // return code 2 without replacing its prior valid package.
    let config_before_invalid = fs::read(&config_output)?;
    let invalid_recipe = format!(
        "{}\nunsupported_m4_b_test_key = true\n",
        String::from_utf8(config_before.clone()).unwrap()
    );
    fs::write(&config_path, invalid_recipe)?;
    let invalid_run = run_batch(&config_script, &caller_b)?;
    assert_code(&invalid_run, 2, &config_script);
    assert_eq!(fs::read(&config_output)?, config_before_invalid);

    assert!(!caller_a.join("filetypes.json").exists());
    assert!(!caller_a.join("presets.json").exists());
    assert!(!caller_b.join("filetypes.json").exists());
    assert!(!caller_b.join("presets.json").exists());

    drop(temp);
    assert!(
        !cleanup_path.exists(),
        "temporary CMD copy was not cleaned up"
    );
    Ok(())
}
