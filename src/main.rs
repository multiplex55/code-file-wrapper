//! Native GUI and CLI dispatch; both export through the shared generation engine.
mod ai_text;
mod app_controller;
mod app_job;
mod assembled_preview;
mod catalog;
mod catalog_job;
mod catalog_policy;
mod cli;
mod context;
mod context_adapter;
mod context_cli;
mod context_delivery;
mod context_selection;
mod detail_transform;
mod detection;
mod duplicates;
mod file_ops;
mod filetypes;
mod generation;
mod gui;
mod instruction_templates;
mod preferences;
mod presets;
mod preview_job;
mod profiles;
mod project_summary;
mod publication;
mod rust_syntax;
mod search;
mod search_job;
mod source_read;
mod source_span;
mod tree;
mod utils;

use crate::cli::{build_run_request, Cli, Command};
use crate::filetypes::get_filetypes;
use crate::generation::{generate_tag_output, GenerationSummary};
use crate::presets::get_presets;
use crate::profiles::{
    delete_profile, find_profile, load_profiles, profile_from_run_args, profile_to_run_request,
    save_profile,
};
use clap::Parser;
use eframe::egui;

#[cfg(windows)]
const OPEN_COMMAND: &str = "notepad";
#[cfg(not(windows))]
const OPEN_COMMAND: &str = "xdg-open";

fn main() {
    let cli = Cli::parse();

    match cli.command {
        None | Some(Command::Gui) => run_gui_flow(),
        Some(Command::ListFileTypes) => list_file_types(),
        Some(Command::ListTemplates) => context_cli::list_templates(),
        Some(Command::Context(args)) => std::process::exit(context_cli::run(*args)),
        Some(Command::ListProfiles) => list_profiles(),
        Some(Command::DeleteProfile { name }) => {
            if let Err(error) = delete_profile(&name) {
                eprintln!("❌ ERROR: {error}");
                std::process::exit(1);
            }
            println!("✅ Deleted profile '{name}'.");
            std::process::exit(0);
        }
        Some(Command::SaveProfile(args)) => {
            let file_type_groups = get_filetypes();
            let presets = get_presets();
            let profile = match profile_from_run_args(args.name, args.run) {
                Ok(profile) => profile,
                Err(error) => {
                    eprintln!("❌ ERROR: {error}");
                    std::process::exit(1);
                }
            };

            if let Err(error) = profile_to_run_request(&profile, &file_type_groups, &presets) {
                eprintln!("❌ ERROR: {error}");
                std::process::exit(1);
            }

            let profile_name = profile.name.clone();
            if let Err(error) = save_profile(profile, args.force) {
                eprintln!("❌ ERROR: {error}");
                std::process::exit(1);
            }

            println!("✅ Saved profile '{profile_name}'.");
            std::process::exit(0);
        }
        Some(Command::RunProfile { name }) => run_profile_command(&name),
        Some(Command::Run(args)) => {
            let file_type_groups = get_filetypes();
            let presets = get_presets();
            let built = match build_run_request(args, &file_type_groups, &presets) {
                Ok(built) => built,
                Err(error) => {
                    eprintln!("❌ ERROR: {error}");
                    std::process::exit(1);
                }
            };

            run_built_request(built);
        }
    }
}

fn run_profile_command(name: &str) -> ! {
    let profiles = load_profiles();
    let Some(profile) = find_profile(&profiles, name) else {
        eprintln!("❌ ERROR: Profile '{name}' does not exist.");
        std::process::exit(1);
    };

    let file_type_groups = get_filetypes();
    let presets = get_presets();
    let built = match profile_to_run_request(profile, &file_type_groups, &presets) {
        Ok(built) => built,
        Err(error) => {
            eprintln!("❌ ERROR: {error}");
            std::process::exit(1);
        }
    };

    run_built_request(built);
}

fn run_built_request(built: crate::cli::BuiltRunRequest) -> ! {
    let open_after = built.request.open_after;
    let extensions_used = built.extensions_used.clone();
    let summary = match generate_tag_output(built.request) {
        Ok(summary) => summary,
        Err(e) => {
            eprintln!("❌ ERROR: Could not generate tag output: {}", e);
            std::process::exit(1);
        }
    };

    if let Some(message) = clipboard_warning(&summary) {
        eprintln!("{message}");
        std::process::exit(1);
    }
    if open_after {
        open_output_file(&summary);
    }

    print_cli_summary(&summary, &extensions_used);
    std::process::exit(0);
}

fn run_gui_flow() {
    let cwd = std::env::current_dir().unwrap_or_else(|err| {
        eprintln!("Could not determine the launch directory: {err}");
        std::process::exit(1);
    });
    let mut path = preferences::location();
    let mut settings_error = None;
    let prefs = match &path {
        Some(file) => match preferences::Preferences::load(file) {
            Ok(prefs) => prefs,
            Err(err) => {
                settings_error = Some(format!(
                    "GUI settings unavailable; existing settings will not be changed: {err}"
                ));
                path = None;
                preferences::Preferences::default()
            }
        },
        None => {
            settings_error =
                Some("No per-user configuration directory; GUI settings are session-only.".into());
            preferences::Preferences::default()
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(prefs.size)
            .with_clamp_size_to_monitor_size(true)
            .with_min_inner_size([540., 420.]),
        ..Default::default()
    };
    if let Err(err) = eframe::run_native(
        "Code File Wrapper",
        options,
        Box::new(move |cc| {
            Ok(Box::new(gui::ContextApp::new(
                &cc.egui_ctx,
                cwd,
                path,
                prefs,
                settings_error,
            )?))
        }),
    ) {
        eprintln!("Could not launch the GUI: {err}");
        std::process::exit(1);
    }
}

fn list_profiles() {
    let profiles = load_profiles();
    if profiles.is_empty() {
        println!("No profiles saved.");
        return;
    }

    for profile in profiles {
        let file_type = profile.file_type.as_deref().unwrap_or("custom extensions");
        println!(
            "{}: dir={} file-type={} output={}",
            profile.name,
            profile.dir.display(),
            file_type,
            profile.output.display()
        );
    }
}

fn list_file_types() {
    for group in get_filetypes() {
        println!("{}: {}", group.name, group.extensions.join(", "));
    }
}

fn print_cli_summary(summary: &GenerationSummary, extensions_used: &[String]) {
    println!("✅ Generation complete.");
    println!("Output path: {}", summary.output_path.display());
    println!("Files included: {}", summary.counts.files_written);
    println!("Files skipped: {}", summary.counts.files_skipped);
    println!(
        "Non-UTF8 files skipped: {}",
        summary.counts.skipped_non_utf8_files
    );
    if summary.counts.skipped_non_utf8_paths > 0 {
        println!(
            "Non-UTF8 paths skipped: {}",
            summary.counts.skipped_non_utf8_paths
        );
    }
    println!("Recursive: {}", summary.recursive);
    println!("Extensions used: {}", extensions_used.join(", "));
}

fn open_output_file(summary: &GenerationSummary) {
    if let Err(e) = std::process::Command::new(OPEN_COMMAND)
        .arg(&summary.output_path)
        .spawn()
    {
        eprintln!(
            "Output saved to {:?}, but opening it failed: {e}",
            summary.output_path
        );
    }
}

fn clipboard_warning(summary: &GenerationSummary) -> Option<String> {
    match &summary.clipboard {
        context::SecondaryStatus::Failed(err) => Some(format!(
            "Output saved to {:?}, but clipboard copy failed: {err}",
            summary.output_path
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn clipboard_failure_diagnostic_reports_saved_artifact() {
        let result = super::GenerationSummary {
            output_path: "saved.txt".into(),
            counts: Default::default(),
            recursive: false,
            clipboard: crate::context::SecondaryStatus::Failed("synthetic error".into()),
            elapsed: std::time::Duration::ZERO,
            published_artifact: None,
            detail: Default::default(),
        };
        assert_eq!(
            super::clipboard_warning(&result).as_deref(),
            Some("Output saved to \"saved.txt\", but clipboard copy failed: synthetic error")
        );
    }
}
