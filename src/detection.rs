//! Bounded, metadata-first project detection.
//!
//! This module only classifies caller-supplied relative names and optional,
//! already-bounded manifest text. It never opens files, runs tools, extracts
//! dependencies, or infers runtime architecture.
#![allow(dead_code)]

use crate::catalog_policy::protected;
use crate::context::RelativeKey;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::Path;

const MAX_EXTENSIONS: usize = 128;
const MAX_LABEL_EXTENSIONS: usize = 8;
pub(crate) const MAX_EVIDENCE: usize = 64;
const MAX_EVIDENCE_PATH_BYTES: usize = 1024;
pub(crate) const MANIFEST_LIMIT: usize = 32 * 1024;

/// A finite, stable set of source-language labels. Build-system names remain
/// in [`ProjectKind`] and are never presented as languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum LanguageKind {
    Rust,
    TypeScript,
    JavaScript,
    Python,
    CSharp,
    FSharp,
    VisualBasic,
    Go,
    Java,
    C,
    Cpp,
    Html,
    Css,
    Ruby,
}

impl LanguageKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::TypeScript => "TypeScript",
            Self::JavaScript => "JavaScript",
            Self::Python => "Python",
            Self::CSharp => "C#",
            Self::FSharp => "F#",
            Self::VisualBasic => "Visual Basic",
            Self::Go => "Go",
            Self::Java => "Java",
            Self::C => "C",
            Self::Cpp => "C++",
            Self::Html => "HTML",
            Self::Css => "CSS",
            Self::Ruby => "Ruby",
        }
    }
}

/// Recognized project/build markers. These are evidence about filenames or
/// declarations, not claims about how a project is deployed or run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ProjectKind {
    RustCargo,
    NodePackage,
    NodeWorkspace,
    PythonProject,
    DotNetProject,
    GoModule,
    JavaMaven,
    JavaGradle,
    CMakeProject,
    WebFiles,
    RubyGem,
    DockerComposeConfiguration,
}

impl ProjectKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::RustCargo => "Rust/Cargo project marker",
            Self::NodePackage => "Node.js package.json marker",
            Self::NodeWorkspace => "Node.js workspace declared in package.json",
            Self::PythonProject => "Python project marker",
            Self::DotNetProject => ".NET project/solution marker",
            Self::GoModule => "Go module/workspace marker",
            Self::JavaMaven => "Java/Maven project marker",
            Self::JavaGradle => "Java/Gradle project marker",
            Self::CMakeProject => "CMake project marker",
            Self::WebFiles => "HTML/CSS web source files",
            Self::RubyGem => "Ruby/Bundler project marker",
            Self::DockerComposeConfiguration => "Docker/Compose configuration",
        }
    }
}

/// Why a particular admitted path is recommended. This is deliberately
/// separate from any manual include/exclude choice.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RecommendationReason {
    Source(LanguageKind),
    ProjectMarker(ProjectKind),
    Documentation,
    SafeExample,
    Configuration,
}

impl RecommendationReason {
    pub fn description(&self) -> String {
        match self {
            Self::Source(language) => format!("Source file ({})", language.label()),
            Self::ProjectMarker(project) => {
                format!("Project/build evidence ({})", project.label())
            }
            Self::Documentation => "Project documentation".to_owned(),
            Self::SafeExample => {
                "Example/template filename (contents are not safety-verified)".to_owned()
            }
            Self::Configuration => "Project configuration".to_owned(),
        }
    }
}

/// Root-relative path and the finite rule that made it useful as evidence.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DetectionEvidence {
    pub path: RelativeKey,
    pub reason: RecommendationReason,
}

/// Content parsing is only used for a bounded `package.json` workspace
/// refinement. The filename remains valid project evidence for every status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ManifestStatus {
    Parsed,
    Unavailable,
    TooLarge,
    InvalidEncoding,
    InvalidContent,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) enum ManifestObservation<'a> {
    #[default]
    NotRequested,
    Text(&'a str),
    Unavailable,
    TooLarge,
    InvalidEncoding,
}

impl ManifestStatus {
    pub const fn description(self) -> &'static str {
        match self {
            Self::Parsed => "package.json parsed within the content limit",
            Self::Unavailable => {
                "manifest content unavailable; detection uses filename evidence only"
            }
            Self::TooLarge => {
                "manifest content exceeded the limit; detection uses filename evidence only"
            }
            Self::InvalidEncoding => {
                "manifest content was not UTF-8; detection uses filename evidence only"
            }
            Self::InvalidContent => {
                "package.json was not a JSON object; detection uses filename evidence only"
            }
        }
    }
}

#[derive(Debug, Default, Clone)]
pub(crate) struct RowDetection {
    pub recommendations: BTreeSet<RecommendationReason>,
    pub manifest_status: Option<ManifestStatus>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct DetectionReport {
    /// Native extension counters, retaining the existing deterministic bound.
    pub extensions: BTreeMap<OsString, usize>,
    /// Occurrences that could not be named in `extensions` (including
    /// overlong extensions), preserving the existing counter contract.
    pub other_extensions: usize,
    /// Observed extensions not recognized as a supported source or common
    /// documentation/configuration format. This map is bounded independently.
    pub unknown_extensions: BTreeMap<OsString, usize>,
    pub other_unknown_extensions: usize,
    pub languages: BTreeSet<LanguageKind>,
    pub projects: BTreeSet<ProjectKind>,
    /// The first 64 root-relative observations by native key and reason,
    /// excluding keys whose encoded length exceeds 1 KiB.
    pub evidence: Vec<DetectionEvidence>,
    /// Counts observations omitted by either the sample size or key length.
    pub omitted_evidence: usize,
    pub recommended_files: usize,
    pub manifest_counts: BTreeMap<ManifestStatus, usize>,
}

#[derive(Default)]
pub(crate) struct DetectionAccumulator {
    report: DetectionReport,
    evidence: BTreeSet<DetectionEvidence>,
}

impl DetectionAccumulator {
    /// Only package.json content is currently useful for a narrow, declared
    /// workspace refinement. The caller performs the admitted-file and byte
    /// limit checks before reading; this method itself never performs I/O.
    pub fn wants_manifest(&self, name: &OsStr) -> bool {
        name.as_encoded_bytes()
            .eq_ignore_ascii_case(b"package.json")
    }

    /// Called once per admitted file. Returns row-local evidence without
    /// retaining those rows. Borrowed manifest text is never retained.
    pub fn observe(
        &mut self,
        key: &RelativeKey,
        manifest: ManifestObservation<'_>,
    ) -> RowDetection {
        let mut row = RowDetection::default();
        // An acknowledged protected file may be admitted for the user's
        // explicit choice, but it must not influence language/project evidence.
        if protected(key.as_path()) {
            return row;
        }

        if let Some(extension) = key.as_path().extension() {
            observe_extension(
                &mut self.report.extensions,
                &mut self.report.other_extensions,
                extension,
            );
            if !known_extension(extension, key.as_path()) {
                observe_extension(
                    &mut self.report.unknown_extensions,
                    &mut self.report.other_unknown_extensions,
                    extension,
                );
            }
        }

        if let Some(language) = language_for_path(key.as_path()) {
            self.report.languages.insert(language);
            row.recommendations
                .insert(RecommendationReason::Source(language));
        }

        if let Some(project) = project_for_path(key.as_path()) {
            self.record_project(&mut row, project);
        }

        if file_name_is(key.as_path(), b"package.json") {
            self.refine_package_json(&mut row, manifest);
        }

        if is_documentation(key.as_path()) {
            row.recommendations
                .insert(RecommendationReason::Documentation);
        }
        if is_safe_example(key.as_path()) {
            row.recommendations
                .insert(RecommendationReason::SafeExample);
        } else if is_general_configuration(key.as_path()) {
            row.recommendations
                .insert(RecommendationReason::Configuration);
        }

        if matches!(
            language_for_path(key.as_path()),
            Some(LanguageKind::Html | LanguageKind::Css)
        ) {
            self.record_project(&mut row, ProjectKind::WebFiles);
        }
        self.report.recommended_files += usize::from(!row.recommendations.is_empty());
        for reason in &row.recommendations {
            self.sample_evidence(key, reason);
        }
        row
    }

    pub fn finish(mut self) -> DetectionReport {
        self.report.evidence = self.evidence.into_iter().collect();
        self.report
    }

    fn refine_package_json(&mut self, row: &mut RowDetection, manifest: ManifestObservation<'_>) {
        let (status, declares_workspace) = match manifest {
            ManifestObservation::NotRequested => return,
            ManifestObservation::Unavailable => (ManifestStatus::Unavailable, false),
            ManifestObservation::TooLarge => (ManifestStatus::TooLarge, false),
            ManifestObservation::InvalidEncoding => (ManifestStatus::InvalidEncoding, false),
            ManifestObservation::Text(text) if text.len() > MANIFEST_LIMIT => {
                (ManifestStatus::TooLarge, false)
            }
            ManifestObservation::Text(text) => {
                match serde_json::from_str::<serde_json::Value>(text) {
                    Ok(value) if value.is_object() => {
                        (ManifestStatus::Parsed, declares_workspaces(&value))
                    }
                    _ => (ManifestStatus::InvalidContent, false),
                }
            }
        };
        row.manifest_status = Some(status);
        *self.report.manifest_counts.entry(status).or_default() += 1;
        if declares_workspace {
            self.record_project(row, ProjectKind::NodeWorkspace);
        }
    }

    fn record_project(&mut self, row: &mut RowDetection, project: ProjectKind) {
        self.report.projects.insert(project);
        row.recommendations
            .insert(RecommendationReason::ProjectMarker(project));
    }

    fn sample_evidence(&mut self, key: &RelativeKey, reason: &RecommendationReason) {
        if key.as_path().as_os_str().len() > MAX_EVIDENCE_PATH_BYTES {
            self.report.omitted_evidence += 1;
            return;
        }
        let evidence = DetectionEvidence {
            path: key.clone(),
            reason: reason.clone(),
        };
        if self.evidence.len() < MAX_EVIDENCE {
            self.evidence.insert(evidence);
        } else {
            self.report.omitted_evidence += 1;
            if self.evidence.last().is_some_and(|last| &evidence < last) {
                self.evidence.pop_last();
                self.evidence.insert(evidence);
            }
        }
    }
}

impl DetectionReport {
    /// Deterministic user-facing label for the detected source languages.
    pub fn language_label(&self) -> String {
        match self.languages.len() {
            0 => {
                let mut labels: Vec<_> = self
                    .extensions
                    .keys()
                    .take(MAX_LABEL_EXTENSIONS)
                    .map(|extension| format!(".{}", extension.to_string_lossy()))
                    .collect();
                if labels.is_empty() {
                    if self.other_extensions != 0 {
                        "Unknown — observed extensions (names omitted by the bounded counter)"
                            .to_owned()
                    } else {
                        "Unknown — no recognized source language or file extensions".to_owned()
                    }
                } else {
                    let omitted = self.extensions.len().saturating_sub(labels.len());
                    if omitted != 0 || self.other_extensions != 0 {
                        labels.push("additional extensions omitted".to_owned());
                    }
                    format!("Unknown — observed extensions: {}", labels.join(", "))
                }
            }
            1 => format!(
                "Auto — {}",
                self.languages.iter().next().expect("one language").label()
            ),
            _ => format!(
                "Mixed — {}",
                self.languages
                    .iter()
                    .map(|language| language.label())
                    .collect::<Vec<_>>()
                    .join(" + ")
            ),
        }
    }
}

fn observe_extension(
    extensions: &mut BTreeMap<OsString, usize>,
    other_extensions: &mut usize,
    extension: &OsStr,
) {
    if extension.len() > 64 {
        *other_extensions += 1;
    } else if let Some(count) = extensions.get_mut(extension) {
        *count += 1;
    } else if extensions.len() < MAX_EXTENSIONS {
        extensions.insert(extension.to_owned(), 1);
    } else if extensions
        .last_key_value()
        .is_some_and(|(last, _)| extension < last)
    {
        *other_extensions += extensions.pop_last().expect("full extension map").1;
        extensions.insert(extension.to_owned(), 1);
    } else {
        *other_extensions += 1;
    }
}

pub(crate) fn language_for_path(path: &Path) -> Option<LanguageKind> {
    path.extension().and_then(language_for_extension)
}

fn known_extension(extension: &OsStr, path: &Path) -> bool {
    if language_for_extension(extension).is_some() || project_for_path(path).is_some() {
        return true;
    }
    const SUPPORT_EXTENSIONS: &[&[u8]] = &[
        b"toml",
        b"json",
        b"xml",
        b"yml",
        b"yaml",
        b"txt",
        b"md",
        b"markdown",
        b"rst",
        b"adoc",
        b"org",
        b"ini",
        b"cfg",
        b"conf",
        b"properties",
        b"props",
        b"targets",
        b"sln",
        b"slnx",
        b"gradle",
        b"kts",
        b"cmake",
        b"mod",
        b"work",
        b"lock",
        b"env",
        b"example",
        b"sample",
        b"template",
        b"dist",
    ];
    SUPPORT_EXTENSIONS
        .iter()
        .any(|known| extension.as_encoded_bytes().eq_ignore_ascii_case(known))
}

fn language_for_extension(extension: &OsStr) -> Option<LanguageKind> {
    let extension = extension.as_encoded_bytes();
    const EXTENSIONS: &[(&[u8], LanguageKind)] = &[
        (b"rs", LanguageKind::Rust),
        (b"ts", LanguageKind::TypeScript),
        (b"tsx", LanguageKind::TypeScript),
        (b"mts", LanguageKind::TypeScript),
        (b"cts", LanguageKind::TypeScript),
        (b"js", LanguageKind::JavaScript),
        (b"jsx", LanguageKind::JavaScript),
        (b"mjs", LanguageKind::JavaScript),
        (b"cjs", LanguageKind::JavaScript),
        (b"py", LanguageKind::Python),
        (b"pyi", LanguageKind::Python),
        (b"pyw", LanguageKind::Python),
        (b"cs", LanguageKind::CSharp),
        (b"fs", LanguageKind::FSharp),
        (b"fsx", LanguageKind::FSharp),
        (b"vb", LanguageKind::VisualBasic),
        (b"go", LanguageKind::Go),
        (b"java", LanguageKind::Java),
        (b"c", LanguageKind::C),
        (b"h", LanguageKind::C),
        (b"cc", LanguageKind::Cpp),
        (b"cpp", LanguageKind::Cpp),
        (b"cxx", LanguageKind::Cpp),
        (b"c++", LanguageKind::Cpp),
        (b"hh", LanguageKind::Cpp),
        (b"hpp", LanguageKind::Cpp),
        (b"hxx", LanguageKind::Cpp),
        (b"html", LanguageKind::Html),
        (b"htm", LanguageKind::Html),
        (b"css", LanguageKind::Css),
        (b"rb", LanguageKind::Ruby),
        (b"rake", LanguageKind::Ruby),
        (b"gemspec", LanguageKind::Ruby),
    ];
    EXTENSIONS
        .iter()
        .find(|(known, _)| extension.eq_ignore_ascii_case(known))
        .map(|(_, language)| *language)
}

fn project_for_path(path: &Path) -> Option<ProjectKind> {
    let name = path.file_name()?;
    let bytes = name.as_encoded_bytes();
    if bytes.eq_ignore_ascii_case(b"Cargo.toml") {
        Some(ProjectKind::RustCargo)
    } else if bytes.eq_ignore_ascii_case(b"package.json") {
        Some(ProjectKind::NodePackage)
    } else if is_python_manifest(bytes) {
        Some(ProjectKind::PythonProject)
    } else if is_dotnet_marker(path, bytes) {
        Some(ProjectKind::DotNetProject)
    } else if bytes.eq_ignore_ascii_case(b"go.mod") || bytes.eq_ignore_ascii_case(b"go.work") {
        Some(ProjectKind::GoModule)
    } else if bytes.eq_ignore_ascii_case(b"pom.xml") {
        Some(ProjectKind::JavaMaven)
    } else if is_gradle_marker(bytes) {
        Some(ProjectKind::JavaGradle)
    } else if bytes.eq_ignore_ascii_case(b"CMakeLists.txt")
        || extension_is(path, b"cmake")
        || bytes.eq_ignore_ascii_case(b"CMakePresets.json")
        || bytes.eq_ignore_ascii_case(b"CMakeUserPresets.json")
    {
        Some(ProjectKind::CMakeProject)
    } else if bytes.eq_ignore_ascii_case(b"Gemfile")
        || bytes.eq_ignore_ascii_case(b"Gemfile.lock")
        || extension_is(path, b"gemspec")
    {
        Some(ProjectKind::RubyGem)
    } else if is_docker_marker(bytes) {
        Some(ProjectKind::DockerComposeConfiguration)
    } else {
        None
    }
}

fn is_python_manifest(name: &[u8]) -> bool {
    [
        b"pyproject.toml".as_slice(),
        b"setup.py",
        b"setup.cfg",
        b"Pipfile",
        b"Pipfile.lock",
        b"tox.ini",
        b"pytest.ini",
        b"environment.yml",
        b"environment.yaml",
        b"poetry.lock",
    ]
    .iter()
    .any(|known| name.eq_ignore_ascii_case(known))
        || (name
            .get(.."requirements".len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"requirements"))
            && name.get("requirements".len()..).is_some_and(|suffix| {
                suffix.is_empty()
                    || suffix.starts_with(b"-")
                    || suffix.starts_with(b".")
                    || suffix.starts_with(b"_")
            })
            && name
                .rsplit(|byte| *byte == b'.')
                .next()
                .is_some_and(|extension| extension.eq_ignore_ascii_case(b"txt")))
}

fn is_dotnet_marker(path: &Path, name: &[u8]) -> bool {
    [
        b"Directory.Build.props".as_slice(),
        b"Directory.Build.targets",
        b"Directory.Packages.props",
        b"global.json",
    ]
    .iter()
    .any(|known| name.eq_ignore_ascii_case(known))
        || [b"csproj".as_slice(), b"fsproj", b"vbproj", b"sln", b"slnx"]
            .iter()
            .any(|extension| extension_is(path, extension))
}

fn is_gradle_marker(name: &[u8]) -> bool {
    [
        b"build.gradle".as_slice(),
        b"build.gradle.kts",
        b"settings.gradle",
        b"settings.gradle.kts",
    ]
    .iter()
    .any(|known| name.eq_ignore_ascii_case(known))
}

fn is_docker_marker(name: &[u8]) -> bool {
    [
        b"compose.yml".as_slice(),
        b"compose.yaml",
        b"docker-compose.yml",
        b"docker-compose.yaml",
        b".dockerignore",
    ]
    .iter()
    .any(|known| name.eq_ignore_ascii_case(known))
        || name.eq_ignore_ascii_case(b"Dockerfile")
        || name
            .strip_prefix(b"Dockerfile.")
            .is_some_and(|suffix| !suffix.is_empty())
        || name.eq_ignore_ascii_case(b"Containerfile")
        || name
            .strip_prefix(b"Containerfile.")
            .is_some_and(|suffix| !suffix.is_empty())
}

fn extension_is(path: &Path, extension: &[u8]) -> bool {
    path.extension()
        .is_some_and(|actual| actual.as_encoded_bytes().eq_ignore_ascii_case(extension))
}

fn file_name_is(path: &Path, name: &[u8]) -> bool {
    path.file_name()
        .is_some_and(|actual| actual.as_encoded_bytes().eq_ignore_ascii_case(name))
}

fn declares_workspaces(package: &serde_json::Value) -> bool {
    let has_package_patterns = |patterns: &[serde_json::Value]| {
        patterns.iter().any(|pattern| {
            pattern
                .as_str()
                .is_some_and(|pattern| !pattern.trim().is_empty())
        })
    };
    match package.get("workspaces") {
        Some(serde_json::Value::Array(patterns)) => has_package_patterns(patterns),
        Some(serde_json::Value::Object(workspaces)) => workspaces
            .get("packages")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|patterns| has_package_patterns(patterns)),
        _ => false,
    }
}

fn is_documentation(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let bytes = name.as_encoded_bytes();
    let has_doc_name = [
        b"README".as_slice(),
        b"CONTRIBUTING",
        b"ARCHITECTURE",
        b"CHANGELOG",
        b"DEVELOPMENT",
        b"OVERVIEW",
        b"CODE_OF_CONDUCT",
    ]
    .iter()
    .any(|prefix| {
        bytes.get(..prefix.len()).is_some_and(|actual| {
            actual.eq_ignore_ascii_case(prefix)
                && bytes
                    .get(prefix.len())
                    .map_or(true, |next| matches!(*next, b'.' | b'-' | b'_'))
        })
    });
    let in_docs_directory = path.components().any(|component| {
        let std::path::Component::Normal(name) = component else {
            return false;
        };
        name.as_encoded_bytes().eq_ignore_ascii_case(b"docs")
            || name.as_encoded_bytes().eq_ignore_ascii_case(b"doc")
    });
    (has_doc_name || in_docs_directory)
        && path.extension().map_or(true, |extension| {
            [
                b"md".as_slice(),
                b"markdown",
                b"rst",
                b"adoc",
                b"txt",
                b"org",
            ]
            .iter()
            .any(|known| extension.as_encoded_bytes().eq_ignore_ascii_case(known))
        })
}

fn is_safe_example(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let bytes = name.as_encoded_bytes();
    [b".example".as_slice(), b".sample", b".template", b".dist"]
        .iter()
        .any(|suffix| {
            bytes
                .windows(suffix.len())
                .enumerate()
                .any(|(start, part)| {
                    part.eq_ignore_ascii_case(suffix)
                        && (start + suffix.len() == bytes.len()
                            || bytes.get(start + suffix.len()) == Some(&b'.'))
                })
        })
}

fn is_general_configuration(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = name.as_encoded_bytes();
    [
        b".editorconfig".as_slice(),
        b".gitattributes",
        b".gitignore",
        b".npmrc",
        b"Makefile",
        b"GNUmakefile",
        b"justfile",
        b"Taskfile.yml",
        b"Taskfile.yaml",
        b"tsconfig.json",
        b"biome.json",
        b"biome.jsonc",
        b"ruff.toml",
        b"mypy.ini",
        b"pytest.ini",
        b"tox.ini",
        b"Cargo.toml",
        b"package.json",
        b"pyproject.toml",
        b"global.json",
    ]
    .iter()
    .any(|known| name.eq_ignore_ascii_case(known))
        || is_gradle_marker(name)
        || is_docker_marker(name)
        || is_dotnet_marker(path, name)
        || is_python_manifest(name)
        || name
            .windows(b".config.".len())
            .any(|part| part.eq_ignore_ascii_case(b".config."))
        || name
            .windows(b".conf.".len())
            .any(|part| part.eq_ignore_ascii_case(b".conf."))
        || name
            .windows(b".ini.".len())
            .any(|part| part.eq_ignore_ascii_case(b".ini."))
        || name
            .windows(b".eslintrc".len())
            .any(|part| part.eq_ignore_ascii_case(b".eslintrc"))
        || name
            .windows(b".prettierrc".len())
            .any(|part| part.eq_ignore_ascii_case(b".prettierrc"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(path: &str) -> RelativeKey {
        RelativeKey::new(Path::new(path)).unwrap()
    }

    #[test]
    fn table_driven_project_families_are_finite_and_order_independent() {
        struct Case {
            name: &'static str,
            files: &'static [(&'static str, Option<&'static str>)],
            languages: &'static [LanguageKind],
            projects: &'static [ProjectKind],
        }

        let cases = [
            Case {
                name: "Rust/Cargo",
                files: &[("Cargo.toml", None), ("src/main.rs", None)],
                languages: &[LanguageKind::Rust],
                projects: &[ProjectKind::RustCargo],
            },
            Case {
                name: "JavaScript/TypeScript package.json",
                files: &[
                    (
                        "package.json",
                        Some(r#"{"name":"sample","workspaces":["packages/*"]}"#),
                    ),
                    ("src/app.js", None),
                    ("packages/types/index.ts", None),
                ],
                languages: &[LanguageKind::TypeScript, LanguageKind::JavaScript],
                projects: &[ProjectKind::NodePackage, ProjectKind::NodeWorkspace],
            },
            Case {
                name: "Python pyproject",
                files: &[
                    ("pyproject.toml", None),
                    ("requirements-dev.txt", None),
                    ("src/app.py", None),
                ],
                languages: &[LanguageKind::Python],
                projects: &[ProjectKind::PythonProject],
            },
            Case {
                name: "Python common manifests",
                files: &[
                    ("requirements.txt", None),
                    ("setup.py", None),
                    ("setup.cfg", None),
                    ("Pipfile", None),
                    ("environment.yml", None),
                ],
                languages: &[LanguageKind::Python],
                projects: &[ProjectKind::PythonProject],
            },
            Case {
                name: ".NET project",
                files: &[
                    ("App.csproj", None),
                    ("Directory.Build.props", None),
                    ("src/App.cs", None),
                ],
                languages: &[LanguageKind::CSharp],
                projects: &[ProjectKind::DotNetProject],
            },
            Case {
                name: ".NET solution",
                files: &[("Solution.sln", None)],
                languages: &[],
                projects: &[ProjectKind::DotNetProject],
            },
            Case {
                name: "Go module",
                files: &[("go.mod", None), ("cmd/app/main.go", None)],
                languages: &[LanguageKind::Go],
                projects: &[ProjectKind::GoModule],
            },
            Case {
                name: "Java Maven",
                files: &[("pom.xml", None), ("src/Main.java", None)],
                languages: &[LanguageKind::Java],
                projects: &[ProjectKind::JavaMaven],
            },
            Case {
                name: "Java Gradle",
                files: &[("build.gradle.kts", None), ("src/Main.java", None)],
                languages: &[LanguageKind::Java],
                projects: &[ProjectKind::JavaGradle],
            },
            Case {
                name: "C/C++ CMake",
                files: &[
                    ("CMakeLists.txt", None),
                    ("src/main.c", None),
                    ("src/widget.cpp", None),
                ],
                languages: &[LanguageKind::C, LanguageKind::Cpp],
                projects: &[ProjectKind::CMakeProject],
            },
            Case {
                name: "HTML/CSS/JavaScript",
                files: &[("index.html", None), ("styles.css", None), ("app.js", None)],
                languages: &[
                    LanguageKind::Html,
                    LanguageKind::Css,
                    LanguageKind::JavaScript,
                ],
                projects: &[ProjectKind::WebFiles],
            },
            Case {
                name: "Ruby/Gemfile",
                files: &[("Gemfile", None), ("lib/app.rb", None)],
                languages: &[LanguageKind::Ruby],
                projects: &[ProjectKind::RubyGem],
            },
            Case {
                name: "Docker/Compose",
                files: &[
                    ("Dockerfile", None),
                    ("compose.yaml", None),
                    ("services/api/Dockerfile.release", None),
                ],
                languages: &[],
                projects: &[ProjectKind::DockerComposeConfiguration],
            },
        ];

        for case in cases {
            let mut accumulator = DetectionAccumulator::default();
            for (path, manifest) in case.files.iter().copied() {
                accumulator.observe(
                    &key(path),
                    manifest.map_or(ManifestObservation::NotRequested, ManifestObservation::Text),
                );
            }
            let report = accumulator.finish();
            assert_eq!(
                report.languages,
                case.languages.iter().copied().collect(),
                "{} languages",
                case.name
            );
            assert_eq!(
                report.projects,
                case.projects.iter().copied().collect(),
                "{} projects",
                case.name
            );
            for (path, _) in case.files.iter().copied() {
                let path = Path::new(path);
                if project_for_path(path).is_some() {
                    if let Some(extension) = path.extension() {
                        assert!(
                            !report.unknown_extensions.contains_key(extension),
                            "{} reported its project-marker extension as unknown",
                            case.name
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn mixed_labels_are_deterministic_and_unknown_extensions_are_reported() {
        let mut forward = DetectionAccumulator::default();
        forward.observe(&key("src/main.rs"), ManifestObservation::NotRequested);
        forward.observe(&key("web/app.ts"), ManifestObservation::NotRequested);
        let mut reverse = DetectionAccumulator::default();
        reverse.observe(&key("web/app.ts"), ManifestObservation::NotRequested);
        reverse.observe(&key("src/main.rs"), ManifestObservation::NotRequested);

        let forward = forward.finish();
        let reverse = reverse.finish();
        assert_eq!(forward.language_label(), "Mixed — Rust + TypeScript");
        assert_eq!(forward.language_label(), reverse.language_label());
        assert_eq!(forward.evidence, reverse.evidence);

        let mut unknown = DetectionAccumulator::default();
        unknown.observe(&key("README.md"), ManifestObservation::NotRequested);
        unknown.observe(&key("data/strange.qzx"), ManifestObservation::NotRequested);
        let unknown = unknown.finish();
        assert!(unknown.languages.is_empty());
        assert_eq!(unknown.unknown_extensions.get(OsStr::new("qzx")), Some(&1));
        assert!(unknown.language_label().contains("Unknown"));
        assert!(unknown.language_label().contains(".md"));
        assert!(unknown.language_label().contains(".qzx"));
    }

    #[test]
    fn recommendations_explain_admitted_source_and_safe_support_files() {
        let mut accumulator = DetectionAccumulator::default();
        let mut rows = BTreeMap::new();
        for path in [
            "src/lib.rs",
            "Cargo.toml",
            "README.md",
            "docs/guide.rst",
            ".env.example",
            "config.example.toml",
            ".editorconfig",
        ] {
            rows.insert(
                key(path),
                accumulator.observe(&key(path), ManifestObservation::NotRequested),
            );
        }
        // Even an acknowledged protected file is not a detection input.
        let protected = accumulator.observe(&key("private.pem"), ManifestObservation::NotRequested);
        let report = accumulator.finish();

        assert!(rows[&key("src/lib.rs")]
            .recommendations
            .contains(&RecommendationReason::Source(LanguageKind::Rust)));
        assert!(rows[&key("Cargo.toml")]
            .recommendations
            .contains(&RecommendationReason::ProjectMarker(ProjectKind::RustCargo)));
        assert!(rows[&key("README.md")]
            .recommendations
            .contains(&RecommendationReason::Documentation));
        assert!(rows[&key("docs/guide.rst")]
            .recommendations
            .contains(&RecommendationReason::Documentation));
        assert!(rows[&key(".env.example")]
            .recommendations
            .contains(&RecommendationReason::SafeExample));
        assert!(rows[&key("config.example.toml")]
            .recommendations
            .contains(&RecommendationReason::SafeExample));
        assert!(rows[&key(".editorconfig")]
            .recommendations
            .contains(&RecommendationReason::Configuration));
        assert!(protected.recommendations.is_empty());
        assert!(!report.extensions.contains_key(OsStr::new("pem")));
        assert!(report
            .evidence
            .iter()
            .all(|evidence| !evidence.path.as_path().is_absolute()));
    }

    #[test]
    fn package_manifest_refinement_falls_back_honestly_when_content_is_unavailable() {
        let too_large = "x".repeat(MANIFEST_LIMIT + 1);
        let cases = [
            (
                "valid workspace",
                ManifestObservation::Text(r#"{"workspaces":["packages/*"]}"#),
                ManifestStatus::Parsed,
                true,
            ),
            (
                "valid package without workspace",
                ManifestObservation::Text(r#"{"name":"sample"}"#),
                ManifestStatus::Parsed,
                false,
            ),
            (
                "invalid JSON",
                ManifestObservation::Text("{"),
                ManifestStatus::InvalidContent,
                false,
            ),
            (
                "invalid encoding",
                ManifestObservation::InvalidEncoding,
                ManifestStatus::InvalidEncoding,
                false,
            ),
            (
                "too large",
                ManifestObservation::Text(too_large.as_str()),
                ManifestStatus::TooLarge,
                false,
            ),
            (
                "unavailable",
                ManifestObservation::Unavailable,
                ManifestStatus::Unavailable,
                false,
            ),
        ];

        assert!(DetectionAccumulator::default().wants_manifest(OsStr::new("package.json")));
        assert!(DetectionAccumulator::default().wants_manifest(OsStr::new("PACKAGE.JSON")));
        assert!(!DetectionAccumulator::default().wants_manifest(OsStr::new("Cargo.toml")));
        assert!(!DetectionAccumulator::default().wants_manifest(OsStr::new("Dockerfile")));

        for (name, contents, expected_status, workspace) in cases {
            let manifest = key("package.json");
            let mut accumulator = DetectionAccumulator::default();
            let row = accumulator.observe(&manifest, contents);
            let report = accumulator.finish();
            assert!(
                report.projects.contains(&ProjectKind::NodePackage),
                "{name}"
            );
            assert_eq!(
                report.projects.contains(&ProjectKind::NodeWorkspace),
                workspace,
                "{name}"
            );
            assert_eq!(row.manifest_status, Some(expected_status), "{name}");
            if expected_status != ManifestStatus::Parsed {
                assert!(
                    row.manifest_status
                        .unwrap()
                        .description()
                        .contains("filename evidence only"),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn native_extension_counters_remain_bounded_and_deterministic() {
        let mut accumulator = DetectionAccumulator::default();
        for index in 0..(MAX_EXTENSIONS + 5) {
            accumulator.observe(
                &key(&format!("file.ext{index:03}")),
                ManifestObservation::NotRequested,
            );
        }
        let report = accumulator.finish();
        assert_eq!(report.extensions.len(), MAX_EXTENSIONS);
        assert_eq!(report.unknown_extensions.len(), MAX_EXTENSIONS);
        assert_eq!(
            report.extensions.values().sum::<usize>() + report.other_extensions,
            MAX_EXTENSIONS + 5
        );
        assert_eq!(
            report.unknown_extensions.values().sum::<usize>() + report.other_unknown_extensions,
            MAX_EXTENSIONS + 5
        );
        assert!(report.extensions.contains_key(OsStr::new("ext000")));
        assert!(!report.extensions.contains_key(OsStr::new("ext132")));
    }

    #[test]
    fn evidence_cap_is_order_independent_and_accounts_for_long_paths() {
        let mut paths: Vec<_> = (0..MAX_EVIDENCE + 5)
            .map(|i| format!("file{i:03}.rs"))
            .collect();
        paths.push(format!("{}/file.rs", "nested/".repeat(150)));
        let report = |paths: &[String]| {
            let mut acc = DetectionAccumulator::default();
            for path in paths {
                acc.observe(&key(path), ManifestObservation::NotRequested);
            }
            acc.finish()
        };
        let first = report(&paths);
        paths.reverse();
        assert_eq!(first, report(&paths));
        assert_eq!(first.evidence.len(), MAX_EVIDENCE);
        assert_eq!(first.omitted_evidence, 6);
        assert_eq!(first.recommended_files, MAX_EVIDENCE + 6);
    }
}
