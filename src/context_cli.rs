//! Headless recipe parsing and preflight.
use crate::{
    context::RelativeKey,
    file_ops::is_git_component,
    filetypes::{checked_groups, find_filetype_group, FILETYPES_FILE},
    instruction_templates::builtins,
    presets::{checked_presets, PresetCommand, PRESET_FILE},
    publication::{self, DirectoryChain, Fingerprint, Stamp},
    search::{Mode, Query},
};
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

const MAX_INPUT: usize = 1024 * 1024;
const MAX_TOTAL: usize = 8 * MAX_INPUT;
const MAX_FILES: usize = 128;
pub(crate) const MAX_SEARCH_QUERIES: usize = 64;

macro_rules! modes {
    ($($name:ident { $($value:ident),+ }),+ $(,)?) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Deserialize, Serialize)]
        #[serde(rename_all = "kebab-case")]
        pub(crate) enum $name { $($value),+ }
    )+};
}

modes! {
    Select { Auto, All, None, Extensions },
    SearchMode { Content, Phrase, Filename, Path, Regex, Symbol, AllTerms, AnyTerm },
    SearchAction { Add, Replace, Intersect },
    SearchScope { Project, Selected, Unselected },
    SearchCoverage { Full, Excerpts },
    DetailMode { Full, Compact, Outline, PublicInterface, PathOnly },
    Summary { Disabled, Compact, Standard, Detailed },
    Duplicates { Off, Detect, Omit },
    Format { AiText, Tagged },
    Report { Text, Json },
    Overwrite { Verified, Never, External },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub(crate) struct DetailRule {
    pub glob: String,
    pub mode: DetailMode,
}

impl TryFrom<String> for DetailRule {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl std::str::FromStr for DetailRule {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (glob, mode) = value
            .rsplit_once('=')
            .ok_or("expected GLOB=MODE for detail rule")?;
        validate_glob(glob)?;
        Ok(Self {
            glob: glob.to_owned(),
            mode: DetailMode::from_str(mode, false)?,
        })
    }
}

// One inventory for Clap, TOML and the merge. Only the raw layer carries
// presence bits; finalized defaulted fields are concrete values.
macro_rules! settings {
    (
        $( $(#[$attr:meta])* $name:ident: $ty:ty = $default:expr; )*
        ;
        $( $(#[$opt_attr:meta])* $opt:ident: $opt_ty:ty; )*
    ) => {
        #[derive(Args, Debug, Default, PartialEq, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            #[arg(skip)]
            version: Option<u32>,
            $($(#[$attr])* $name: Option<$ty>,)*
            $($(#[$opt_attr])* $opt: Option<$opt_ty>,)*
        }

        #[derive(Debug)]
        #[allow(dead_code)] // Consumers land in the selection/rendering milestones.
        pub(crate) struct Options {
            $(pub $name: $ty,)*
            $(pub $opt: Option<$opt_ty>,)*
        }

        impl Raw {
            fn overlay(self, cli: Self) -> Self {
                Self {
                    version: self.version,
                    $($name: cli.$name.or(self.$name),)*
                    $($opt: cli.$opt.or(self.$opt),)*
                }
            }

            fn defaults(self) -> Options {
                Options {
                    $($name: self.$name.unwrap_or_else(|| $default),)*
                    $($opt: self.$opt,)*
                }
            }
        }
    };
}

settings! {
    #[arg(long, value_enum, help_heading = "Selection")]
    select: Select = Select::Auto;
    #[arg(long, help_heading = "Selection", help = "File-type group (repeatable)")]
    file_type: Vec<String> = Vec::new();
    #[arg(long, help_heading = "Selection", help = "Extension (repeatable)")]
    ext: Vec<String> = Vec::new();
    #[arg(long, help_heading = "Selection", help = "Root-relative file (repeatable)")]
    include_file: Vec<PathBuf> = Vec::new();
    #[arg(long, help_heading = "Selection", help = "Root-relative include glob with '/' separators (repeatable; use **/ for any depth)")]
    include: Vec<String> = Vec::new();
    #[arg(long, help_heading = "Selection", help = "Root-relative exclude glob with '/' separators (repeatable; use **/ for any depth)")]
    exclude: Vec<String> = Vec::new();
    #[arg(long, action = clap::ArgAction::SetTrue, help_heading = "Selection")]
    recursive: bool = true;
    #[arg(long, action = clap::ArgAction::SetTrue, help_heading = "Selection")]
    smart_exclusions: bool = true;
    #[arg(long, action = clap::ArgAction::SetTrue, help_heading = "Selection")]
    respect_gitignore: bool = true;
    #[arg(long, help_heading = "Search", help = "Query (repeatable)")]
    search: Vec<String> = Vec::new();
    #[arg(long, value_enum, help_heading = "Search")]
    search_mode: SearchMode = SearchMode::Content;
    #[arg(long, value_enum, help_heading = "Search")]
    search_action: SearchAction = SearchAction::Add;
    #[arg(long, value_enum, help_heading = "Search")]
    search_scope: SearchScope = SearchScope::Project;
    #[arg(long, help_heading = "Search", help = "Search extension filter (repeatable)")]
    search_ext: Vec<String> = Vec::new();
    #[arg(long, action = clap::ArgAction::SetTrue, help_heading = "Search")]
    case_sensitive: bool = false;
    #[arg(long, action = clap::ArgAction::SetTrue, help_heading = "Search")]
    whole_word: bool = false;
    #[arg(long, value_enum, help_heading = "Search")]
    search_coverage: SearchCoverage = SearchCoverage::Full;
    #[arg(long, help_heading = "Search", help = "Excerpt context lines (0–200, default 20)")]
    excerpt_radius: u16 = 20;
    #[arg(long, value_enum, help_heading = "Representation")]
    detail: DetailMode = DetailMode::Full;
    #[arg(long, value_name = "GLOB=MODE", help_heading = "Representation",
          help = "Per-file detail (repeatable, last matching rule wins)")]
    detail_rule: Vec<DetailRule> = Vec::new();
    #[arg(long, value_enum, help_heading = "Representation")]
    summary: Summary = Summary::Standard;
    #[arg(long, action = clap::ArgAction::SetTrue, help_heading = "Representation")]
    line_numbers: bool = false;
    #[arg(long, value_enum, help_heading = "Representation")]
    duplicates: Duplicates = Duplicates::Detect;
    #[arg(long, help_heading = "Representation", help = "Selected root-relative representative for --duplicates omit (repeatable)")]
    duplicate_prefer: Vec<PathBuf> = Vec::new();
    #[arg(long, value_enum, help_heading = "Representation")]
    format: Format = Format::AiText;
    #[arg(long, help_heading = "Instructions", help = "Overview text file (repeatable)")]
    overview_file: Vec<PathBuf> = Vec::new();
    #[arg(long, help_heading = "Instructions", help = "Rich template ID or name (repeatable)")]
    template: Vec<String> = Vec::new();
    #[arg(long, help_heading = "Instructions", help = "Legacy preset name (repeatable)")]
    preset: Vec<String> = Vec::new();
    #[arg(long, help_heading = "Instructions", help = "Additional instruction file (repeatable)")]
    additional_file: Vec<PathBuf> = Vec::new();
    #[arg(long, action = clap::ArgAction::SetTrue, help_heading = "Delivery")]
    dry_run: bool = false;
    #[arg(long, value_enum, help_heading = "Delivery")]
    report: Report = Report::Text;
    #[arg(long, action = clap::ArgAction::SetTrue, conflicts_with = "verbose", help_heading = "Delivery")]
    quiet: bool = false;
    #[arg(long, action = clap::ArgAction::SetTrue, help_heading = "Delivery")]
    verbose: bool = false;
    #[arg(long, action = clap::ArgAction::SetTrue, help_heading = "Delivery")]
    allow_partial: bool = false;
    #[arg(long, value_enum, help_heading = "Delivery")]
    overwrite: Overwrite = Overwrite::Verified;
    #[arg(long, action = clap::ArgAction::SetTrue, help_heading = "Delivery")]
    copy: bool = false;
    #[arg(long, action = clap::ArgAction::SetTrue, help_heading = "Delivery")]
    open: bool = false;
    #[arg(long, action = clap::ArgAction::SetTrue, help_heading = "Delivery")]
    reveal: bool = false;
    ;
    #[arg(long, help_heading = "Paths")]
    dir: PathBuf;
    #[arg(long, help_heading = "Paths", help = "Output file (default tags_output.txt)")]
    output: PathBuf;
    #[arg(long, help_heading = "Paths")]
    filetypes_file: PathBuf;
    #[arg(long, help_heading = "Paths")]
    presets_file: PathBuf;
    #[arg(long, help_heading = "Search")]
    search_subtree: PathBuf;
    #[arg(long, help_heading = "Instructions")]
    task: String;
    #[arg(long, help_heading = "Instructions")]
    task_file: PathBuf;
    #[arg(long, help_heading = "Instructions")]
    constraints: String;
    #[arg(long, help_heading = "Instructions")]
    constraints_file: PathBuf;
    #[arg(long, help_heading = "Instructions")]
    response_requirements: String;
    #[arg(long, help_heading = "Instructions")]
    response_requirements_file: PathBuf;
    #[arg(long, help_heading = "Instructions")]
    acceptance: String;
    #[arg(long, help_heading = "Instructions")]
    acceptance_file: PathBuf;
    #[arg(long, help_heading = "Instructions")]
    project_instructions_file: PathBuf;
    #[arg(long, help_heading = "Instructions")]
    additional: String;
}

#[derive(Args, Debug)]
#[command(after_help = "\
Example: code-file-wrapper context --config project.toml
Use --list-file-types (optionally with --filetypes-file) for read-only discovery.
CLI paths are launch-relative; TOML uses version = 1 and snake_case keys.
TOML paths are recipe-relative; selection keys and globs are always root-relative.
Repeated CLI flags replace the TOML list; [] clears a TOML list.
Defaults: auto selection (extensions if filters supplied), recursive, smart
exclusions and gitignore on; content/add/project/full search, case-insensitive;
full detail, standard summary, detect duplicates, ai-text, text report,
verified overwrite, no post-actions. Inputs: 1 MiB/file, 8 MiB total, 128 files.
Search accepts at most 64 queries per invocation.
Repeated queries share the 50,000-candidate, 128 MiB and 2,000-result limits.
Dry-run plans only (no output or post-actions). AI text is the default;
choose --format tagged for the tagged package format.
Verified overwrite requires a complete recognized wrapper even outside the
project (unlike legacy run). Never refuses any existing file. External can
replace ordinary files only outside the project. No mode bypasses input, alias
or mutation protection. Both formats are limited to 64 MiB for publication
so they can be verified on repeat runs. --open requires a .txt output.
Exit 0: complete success/plan; 2: invalid recipe or selection; 1: pre-save
failure; 3: accepted partial (may be saved); 4: fully saved, post-action failed.
Partial (3) takes precedence over post-action failure; check published in JSON.
Clap parse errors use stderr, not JSON. Forced termination/Ctrl+C is not
cooperative cancellation and can leave a temporary sibling.")]
pub(crate) struct ContextArgs {
    #[arg(long, help_heading = "Paths")]
    config: Option<PathBuf>,
    #[arg(long, help = "List file-type groups without scanning or exporting")]
    list_file_types: bool,
    #[command(flatten)]
    raw: Raw,
    #[arg(long, conflicts_with = "recursive", help_heading = "Selection")]
    no_recursive: bool,
    #[arg(long, conflicts_with = "smart_exclusions", help_heading = "Selection")]
    no_smart_exclusions: bool,
    #[arg(long, conflicts_with = "respect_gitignore", help_heading = "Selection")]
    no_respect_gitignore: bool,
    #[arg(long, conflicts_with = "case_sensitive", help_heading = "Search")]
    ignore_case: bool,
    #[arg(long, conflicts_with = "whole_word", help_heading = "Search")]
    no_whole_word: bool,
    #[arg(long, conflicts_with = "line_numbers", help_heading = "Representation")]
    no_line_numbers: bool,
    #[arg(long, conflicts_with = "copy", help_heading = "Delivery")]
    no_copy: bool,
    #[arg(long, conflicts_with = "open", help_heading = "Delivery")]
    no_open: bool,
    #[arg(long, conflicts_with = "reveal", help_heading = "Delivery")]
    no_reveal: bool,
}

impl ContextArgs {
    fn normalize_cli_switches(&mut self) {
        // Clap's SetTrue action injects false for an absent flag, including
        // Option<bool>. Only true can come from this CLI action. Normalize
        // that synthetic false before applying the explicit negative flags.
        for field in [
            &mut self.raw.dry_run,
            &mut self.raw.quiet,
            &mut self.raw.verbose,
            &mut self.raw.allow_partial,
        ] {
            *field = field.filter(|value| *value);
        }
        for (disabled, field) in [
            (self.no_recursive, &mut self.raw.recursive),
            (self.no_smart_exclusions, &mut self.raw.smart_exclusions),
            (self.no_respect_gitignore, &mut self.raw.respect_gitignore),
            (self.ignore_case, &mut self.raw.case_sensitive),
            (self.no_whole_word, &mut self.raw.whole_word),
            (self.no_line_numbers, &mut self.raw.line_numbers),
            (self.no_copy, &mut self.raw.copy),
            (self.no_open, &mut self.raw.open),
            (self.no_reveal, &mut self.raw.reveal),
        ] {
            *field = if disabled {
                Some(false)
            } else {
                field.filter(|value| *value)
            };
        }
    }
}

impl Raw {
    fn resolve_paths(&mut self, base: &Path) -> Result<(), String> {
        for path in [
            &mut self.dir,
            &mut self.output,
            &mut self.filetypes_file,
            &mut self.presets_file,
            &mut self.task_file,
            &mut self.constraints_file,
            &mut self.response_requirements_file,
            &mut self.acceptance_file,
            &mut self.project_instructions_file,
        ]
        .into_iter()
        .filter_map(Option::as_mut)
        .chain(self.overview_file.iter_mut().flatten())
        .chain(self.additional_file.iter_mut().flatten())
        {
            *path = absolute(base, path)?;
        }
        Ok(())
    }
}

fn absolute(base: &Path, path: &Path) -> Result<PathBuf, String> {
    use std::path::Component;
    if path.as_os_str().is_empty()
        || path.as_os_str().to_str().is_none()
        || path.as_os_str().as_encoded_bytes().contains(&0)
        || (!path.is_absolute()
            && matches!(
                path.components().next(),
                Some(Component::Prefix(_) | Component::RootDir)
            ))
    {
        return Err("expected a nonempty UTF-8 absolute or origin-relative path".into());
    }
    // Do not normalize away a terminal slash or `/.` before filename validation.
    Ok(base.join(path))
}

fn filename(path: &Path) -> Result<&std::ffi::OsStr, String> {
    let terminal = path
        .as_os_str()
        .as_encoded_bytes()
        .rsplit(|&byte| byte == b'/' || (cfg!(windows) && byte == b'\\'))
        .next();
    if matches!(terminal, Some(b"" | b"." | b"..")) {
        return Err(at(path, "expected a terminal filename"));
    }
    let name = path
        .file_name()
        .ok_or_else(|| at(path, "missing filename"))?;
    key(Path::new(name))?;
    Ok(name)
}

fn key(path: &Path) -> Result<RelativeKey, String> {
    if path.to_str().is_none() {
        return Err("expected a UTF-8 root-relative key".into());
    }
    RelativeKey::new(path).map_err(|e| at(path, e))
}

fn validate_glob(glob: &str) -> Result<(), String> {
    if glob.starts_with('!') || key(Path::new(glob)).is_err() {
        return Err("expected a root-relative glob without traversal or negation".into());
    }
    Ok(())
}

fn at(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{}: {error}", path.display())
}

// Keep both the caller's path (for checking spelling/retargeting later) and
// the opened identity + revision. The publication milestone must revalidate.
#[derive(Debug)]
#[allow(dead_code)]
pub(crate) struct InputSnapshot {
    pub requested: PathBuf,
    pub canonical: PathBuf,
    pub parent: DirectoryChain,
    pub stamp: Stamp,
    pub fingerprint: Fingerprint,
    pub text: String,
}

#[derive(Default)]
struct Inputs {
    bytes: usize,
    files: Vec<InputSnapshot>,
    absent_stores: Vec<PathBuf>,
}

impl Inputs {
    fn read(&mut self, path: &Path, implicit_store: bool) -> Result<Option<&str>, String> {
        filename(path)?;
        if implicit_store {
            match fs::symlink_metadata(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    self.absent_stores.push(path.to_owned());
                    return Ok(None);
                }
                Err(e) => return Err(at(path, e)),
                Ok(_) => {}
            }
        }
        if self.files.len() == MAX_FILES {
            return Err("too many recipe/instruction/store inputs".into());
        }
        let result = (|| -> io::Result<InputSnapshot> {
            let parent_path = path.parent().expect("absolute file path").canonicalize()?;
            let parent = DirectoryChain::capture(&parent_path)?;
            let leaf = path.file_name().expect("validated filename");
            let bound = parent_path.join(leaf);
            let mut file = publication::open_file(&bound)?;
            let stamp = publication::inspect(&file)?;
            let limit = MAX_INPUT.min(MAX_TOTAL - self.bytes);
            if stamp.size > limit as u64 {
                return Err(io::Error::other(
                    "input exceeds per-file or aggregate limit",
                ));
            }
            let mut bytes = Vec::new();
            (&mut file).take(limit as u64 + 1).read_to_end(&mut bytes)?;
            if bytes.len() > limit {
                return Err(io::Error::other(
                    "input exceeds per-file or aggregate limit",
                ));
            }
            let fingerprint = publication::fingerprint(bytes.as_slice())?;
            parent.check()?;
            if path.parent().unwrap().canonicalize()? != parent_path
                || publication::inspect(&file)? != stamp
                || publication::inspect(&publication::open_file(path)?)? != stamp
                || stamp.size != bytes.len() as u64
            {
                return Err(io::Error::other("input changed while reading"));
            }
            let canonical = bound.canonicalize()?;
            if publication::inspect(&publication::open_file(&canonical)?)? != stamp {
                return Err(io::Error::other("input changed while resolving its path"));
            }
            let text = String::from_utf8(bytes)
                .map_err(|_| io::Error::other("input is not valid UTF-8"))?;
            if text.contains('\0') {
                return Err(io::Error::other("input contains a NUL character"));
            }
            Ok(InputSnapshot {
                requested: path.to_owned(),
                canonical,
                parent,
                stamp,
                fingerprint,
                text,
            })
        })();
        let input = result.map_err(|e| at(path, e))?;
        self.bytes += input.text.len();
        self.files.push(input);
        Ok(self.files.last().map(|input| input.text.as_str()))
    }
}

#[derive(Debug)]
#[allow(dead_code)]
pub(crate) struct OutputPreflight {
    pub requested: PathBuf,
    pub path: PathBuf,
    pub parent: DirectoryChain,
    pub existing: Option<Stamp>,
}

impl OutputPreflight {
    fn capture(requested: PathBuf, inputs: &Inputs) -> Result<Self, String> {
        let name = filename(&requested)?;
        if name
            .as_encoded_bytes()
            .starts_with(publication::TEMP_PREFIX.as_bytes())
        {
            return Err(at(&requested, "reserved temporary export filename"));
        }
        let parent_path = requested
            .parent()
            .expect("absolute output")
            .canonicalize()
            .map_err(|e| at(&requested, format!("invalid output parent: {e}")))?;
        if parent_path.components().any(is_git_component)
            || Path::new(name).components().any(is_git_component)
        {
            return Err(at(&requested, "cannot export into Git internals"));
        }
        let parent = DirectoryChain::capture(&parent_path)
            .map_err(|e| at(&requested, format!("invalid output parent: {e}")))?;
        let path = parent_path.join(name);
        let existing = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(at(&path, e)),
            Ok(_) => Some(
                publication::open_file(&path)
                    .and_then(|file| publication::inspect(&file))
                    .map_err(|e| at(&path, e))?,
            ),
        };
        for input in &inputs.files {
            if path == input.canonical
                || existing.is_some_and(|stamp| stamp.identity == input.stamp.identity)
            {
                return Err(at(
                    &path,
                    "output aliases a recipe, instruction, or store input",
                ));
            }
        }
        for store in &inputs.absent_stores {
            let store_parent = store
                .parent()
                .unwrap()
                .canonicalize()
                .map_err(|e| at(store, e))?;
            if parent_path == store_parent
                && (name == store.file_name().unwrap()
                    || (cfg!(windows)
                        && name
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&store.file_name().unwrap().to_string_lossy())))
            {
                return Err(at(&path, "output would create a referenced store"));
            }
        }
        if existing.is_some_and(|stamp| stamp.links != 1) {
            return Err(at(
                &path,
                "output has multiple hard links or unknown link count",
            ));
        }
        parent.check().map_err(|e| at(&path, e))?;
        if requested
            .parent()
            .unwrap()
            .canonicalize()
            .map_err(|e| at(&path, e))?
            != parent_path
        {
            return Err(at(&path, "output parent changed during validation"));
        }
        Ok(Self {
            requested,
            path,
            parent,
            existing,
        })
    }
}

#[derive(Debug)]
#[allow(dead_code)]
pub(crate) struct ResolvedSettings {
    pub options: Options,
    pub root: PathBuf,
    pub root_chain: DirectoryChain,
    pub output: OutputPreflight,
    pub include_files: Vec<RelativeKey>,
    pub search_subtree: Option<RelativeKey>,
    pub duplicate_prefer: Vec<RelativeKey>,
    pub extensions: BTreeSet<String>,
    pub search_extensions: BTreeSet<String>,
    pub queries: Vec<Query>,
    pub presets: Vec<PresetCommand>,
    pub inputs: Vec<InputSnapshot>,
    pub absent_stores: Vec<PathBuf>,
    pub config_path: Option<PathBuf>,
}

fn extension(ext: &str) -> Result<String, String> {
    let ext = ext.trim_start_matches('.');
    if ext.is_empty()
        || ext.contains(['/', '\\', ':', '\0'])
        || ext.chars().any(char::is_whitespace)
    {
        return Err(
            "invalid extension; use a relative file or glob for extensionless files".into(),
        );
    }
    Ok(ext.to_ascii_lowercase())
}

impl From<SearchMode> for Mode {
    fn from(mode: SearchMode) -> Self {
        match mode {
            SearchMode::Content => Self::Content,
            SearchMode::Phrase => Self::Phrase,
            SearchMode::Filename => Self::Filename,
            SearchMode::Path => Self::Path,
            SearchMode::Regex => Self::Regex,
            SearchMode::Symbol => Self::Symbol,
            SearchMode::AllTerms => Self::AllTerms,
            SearchMode::AnyTerm => Self::AnyTerm,
        }
    }
}

enum Invocation {
    ListGroups(Vec<crate::filetypes::FileTypeGroup>),
    Generate(Box<ResolvedSettings>),
}

fn groups(
    inputs: &mut Inputs,
    explicit: Option<&Path>,
    launch: &Path,
) -> Result<Vec<crate::filetypes::FileTypeGroup>, String> {
    let implicit = launch.join(FILETYPES_FILE);
    let path = explicit.unwrap_or(&implicit);
    checked_groups(inputs.read(path, explicit.is_none())?).map_err(|e| at(path, e))
}

#[cfg(test)]
fn resolve(args: ContextArgs, launch: &Path) -> Result<Invocation, String> {
    resolve_with_report(args, launch, &mut Report::Text)
}

fn resolve_with_report(
    mut args: ContextArgs,
    launch: &Path,
    report: &mut Report,
) -> Result<Invocation, String> {
    args.normalize_cli_switches();
    args.raw.resolve_paths(launch)?;
    let mut inputs = Inputs::default();
    if args.list_file_types {
        let explicit = args.raw.filetypes_file.take();
        if args.config.is_some() || args.raw != Raw::default() {
            return Err("--list-file-types accepts only --filetypes-file".into());
        }
        return groups(&mut inputs, explicit.as_deref(), launch).map(Invocation::ListGroups);
    }
    let mut config_dir = launch.to_owned();
    let mut config = Raw::default();
    let mut config_path = None;
    if let Some(path) = args.config {
        let path = absolute(launch, &path)?;
        let text = inputs.read(&path, false)?.expect("explicit input");
        // TOML diagnostics contain source lines, which may include literal task text.
        config = toml::from_str(text).map_err(|e: toml::de::Error| {
            let offset = e.span().map_or(0, |span| span.start);
            at(
                &path,
                format!("invalid v1 TOML at byte {offset} (syntax, field or value)"),
            )
        })?;
        *report = args.raw.report.or(config.report).unwrap_or(Report::Text);
        if config.version != Some(1) {
            return Err(at(&path, "required recipe version = 1"));
        }
        config_dir = path.parent().expect("absolute config").to_owned();
        config_path = Some(path);
        config.resolve_paths(&config_dir)?;
    }
    let mut raw = config.overlay(args.raw);
    let filters = raw.file_type.as_ref().is_some_and(|v| !v.is_empty())
        || raw.ext.as_ref().is_some_and(|v| !v.is_empty());
    match (raw.select, filters) {
        (None, true) => raw.select = Some(Select::Extensions),
        (Some(Select::Extensions), false) => {
            return Err("--select extensions requires a group or extension".into())
        }
        (Some(mode), true) if mode != Select::Extensions => {
            return Err("file-type and extension filters require --select extensions".into());
        }
        _ => {}
    }
    // Validate the merged presence bits before applying defaults. Empty
    // lists intentionally clear a setting and are not active search controls.
    let has_search = raw.search.as_ref().is_some_and(|v| !v.is_empty());
    if !has_search
        && (raw.search_mode.is_some()
            || raw.search_action.is_some()
            || raw.search_scope.is_some()
            || raw.search_subtree.is_some()
            || raw.search_ext.as_ref().is_some_and(|v| !v.is_empty())
            || raw.case_sensitive.is_some()
            || raw.whole_word.is_some()
            || raw.search_coverage.is_some()
            || raw.excerpt_radius.is_some())
    {
        return Err("search controls require at least one --search query".into());
    }
    if raw.excerpt_radius.is_some() && raw.search_coverage != Some(SearchCoverage::Excerpts) {
        return Err("--excerpt-radius requires --search-coverage excerpts".into());
    }
    let options = raw.defaults();
    validate_options(&options)?;
    let root_request = options
        .dir
        .as_deref()
        .ok_or("missing project root (--dir)")?;
    let root = root_request
        .canonicalize()
        .map_err(|e| at(root_request, e))?;
    let root_chain = DirectoryChain::capture(&root).map_err(|e| at(root_request, e))?;

    let include_files = options
        .include_file
        .iter()
        .map(|path| key(path))
        .collect::<Result<_, _>>()?;
    let duplicate_prefer = options
        .duplicate_prefer
        .iter()
        .map(|path| key(path))
        .collect::<Result<_, _>>()?;
    let search_subtree = options.search_subtree.as_deref().map(key).transpose()?;
    let queries = options
        .search
        .iter()
        .map(|text| {
            let query = Query {
                text: text.clone(),
                mode: options.search_mode.into(),
                case_sensitive: options.case_sensitive,
                whole_word: options.whole_word,
                ..Query::default()
            };
            // Regex diagnostics echo the search text, so keep the reported error neutral.
            match query.compile() {
                Ok(Some(_)) => Ok(query),
                Ok(None) => Err("search queries must not be blank"),
                Err(_) => Err("invalid or oversized search query for the selected mode"),
            }
        })
        .collect::<Result<_, _>>()?;

    let mut extensions = options
        .ext
        .iter()
        .map(|ext| extension(ext))
        .collect::<Result<BTreeSet<_>, _>>()?;
    let search_extensions = options
        .search_ext
        .iter()
        .map(|ext| extension(ext))
        .collect::<Result<_, _>>()?;
    if !options.file_type.is_empty() {
        let groups = groups(&mut inputs, options.filetypes_file.as_deref(), launch)?;
        for name in &options.file_type {
            let group = find_filetype_group(&groups, name).ok_or_else(|| {
                format!("unknown file-type group '{name}'; use context --list-file-types")
            })?;
            for ext in &group.extensions {
                extensions.insert(extension(ext)?);
            }
        }
    }
    let mut presets = Vec::new();
    if !options.preset.is_empty() {
        let implicit = launch.join(PRESET_FILE);
        let path = options.presets_file.as_deref().unwrap_or(&implicit);
        let available = checked_presets(inputs.read(path, options.presets_file.is_none())?)
            .map_err(|e| at(path, e))?;
        for name in &options.preset {
            presets.push(
                available
                    .iter()
                    .find(|preset| preset.name.eq_ignore_ascii_case(name))
                    .ok_or_else(|| format!("unknown preset '{name}'"))?
                    .clone(),
            );
        }
    }
    for path in options
        .overview_file
        .iter()
        .chain(&options.additional_file)
        .map(PathBuf::as_path)
        .chain(
            [
                options.task_file.as_deref(),
                options.constraints_file.as_deref(),
                options.response_requirements_file.as_deref(),
                options.acceptance_file.as_deref(),
                options.project_instructions_file.as_deref(),
            ]
            .into_iter()
            .flatten(),
        )
    {
        inputs.read(path, false)?;
    }
    let requested = options
        .output
        .clone()
        .unwrap_or_else(|| config_dir.join("tags_output.txt"));
    let output = OutputPreflight::capture(requested, &inputs)?;
    if options.overwrite == Overwrite::Never && output.existing.is_some() {
        return Err(at(
            &output.path,
            "output already exists (--overwrite never)",
        ));
    }
    Ok(Invocation::Generate(Box::new(ResolvedSettings {
        options,
        root,
        root_chain,
        output,
        include_files,
        search_subtree,
        duplicate_prefer,
        extensions,
        search_extensions,
        queries,
        presets,
        inputs: inputs.files,
        absent_stores: inputs.absent_stores,
        config_path,
    })))
}

fn validate_options(options: &Options) -> Result<(), String> {
    if options.search.len() > MAX_SEARCH_QUERIES {
        return Err(format!(
            "at most {MAX_SEARCH_QUERIES} --search queries are supported per invocation"
        ));
    }
    if options.quiet && options.verbose {
        return Err("--quiet and --verbose are mutually exclusive".into());
    }
    if options.dry_run && (options.copy || options.open || options.reveal) {
        return Err("--dry-run cannot request post-actions".into());
    }
    if options.format == Format::Tagged && !options.overview_file.is_empty() {
        return Err("overview files require --format ai-text".into());
    }
    if !options.duplicate_prefer.is_empty() && options.duplicates != Duplicates::Omit {
        return Err("--duplicate-prefer requires --duplicates omit".into());
    }
    if options.search_subtree.is_some()
        && (!options.recursive || options.search_scope != SearchScope::Project)
    {
        return Err("--search-subtree requires recursive project search".into());
    }
    if options.excerpt_radius > 200 {
        return Err("--excerpt-radius must be between 0 and 200".into());
    }
    if options.whole_word && matches!(options.search_mode, SearchMode::Regex | SearchMode::Symbol) {
        return Err("--whole-word is not applicable to regex or symbol search".into());
    }
    let outline = |mode| matches!(mode, DetailMode::Outline | DetailMode::PublicInterface);
    if options.search_coverage == SearchCoverage::Excerpts
        && (matches!(options.search_mode, SearchMode::Filename | SearchMode::Path)
            || outline(options.detail)
            || options.detail_rule.iter().any(|rule| outline(rule.mode)))
    {
        return Err(
            "excerpts require content matches and a detail other than outline or public-interface"
                .into(),
        );
    }
    for glob in options.include.iter().chain(&options.exclude) {
        validate_glob(glob)?;
    }
    Ok(())
}

pub(crate) fn list_templates() {
    for template in builtins() {
        println!("{}\t{}", template.id, template.name);
    }
}

pub(crate) fn run(args: ContextArgs) -> i32 {
    let mut report = args.raw.report.unwrap_or(Report::Text);
    let launch = match env::current_dir() {
        Ok(path) => path,
        Err(error) => return crate::context_delivery::failure(report, 1, error.to_string()),
    };
    match resolve_with_report(args, &launch, &mut report) {
        Ok(Invocation::ListGroups(groups)) => {
            println!(
                "{}",
                crate::filetypes::format_available_filetype_groups(&groups)
            );
            0
        }
        Ok(Invocation::Generate(settings)) => crate::context_delivery::run(&settings),
        Err(error) => crate::context_delivery::failure(report, 2, error),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::cli::{Cli, Command};
    use clap::{CommandFactory, Parser};

    fn parse(flags: &[&str]) -> ContextArgs {
        let cli = Cli::try_parse_from(
            ["wrapper", "context"]
                .into_iter()
                .chain(flags.iter().copied()),
        )
        .unwrap();
        let Some(Command::Context(args)) = cli.command else {
            panic!("expected context dispatch");
        };
        *args
    }

    pub(crate) fn resolved(flags: &[&str], launch: &Path) -> Box<ResolvedSettings> {
        let Invocation::Generate(settings) = resolve(parse(flags), launch).unwrap() else {
            panic!("expected generation settings");
        };
        settings
    }

    pub(crate) fn failure(flags: &[&str], launch: &Path) -> String {
        match resolve(parse(flags), launch) {
            Err(error) => error,
            Ok(_) => panic!("expected validation failure"),
        }
    }

    #[test]
    fn help_inventory_and_separate_conflicting_flags() {
        let cli = Cli::command();
        cli.clone().debug_assert();
        let context = cli.find_subcommand("context").unwrap();
        let actual: BTreeSet<_> = context
            .get_arguments()
            .filter_map(|arg| arg.get_long())
            .collect();
        let expected: BTreeSet<_> = "config dir output select file-type ext include-file include exclude \
            recursive no-recursive smart-exclusions no-smart-exclusions respect-gitignore no-respect-gitignore \
            filetypes-file presets-file search search-mode search-action search-scope search-subtree search-ext \
            case-sensitive ignore-case whole-word no-whole-word search-coverage excerpt-radius detail detail-rule \
            summary line-numbers no-line-numbers duplicates duplicate-prefer format overview-file template preset \
            task task-file constraints constraints-file response-requirements response-requirements-file \
            acceptance acceptance-file project-instructions-file additional-file additional dry-run report quiet \
            verbose allow-partial overwrite copy no-copy open no-open reveal no-reveal list-file-types"
            .split_whitespace().collect();
        assert_eq!(actual, expected);
        for (positive, negative) in [
            ("--recursive", "--no-recursive"),
            ("--smart-exclusions", "--no-smart-exclusions"),
            ("--respect-gitignore", "--no-respect-gitignore"),
            ("--case-sensitive", "--ignore-case"),
            ("--whole-word", "--no-whole-word"),
            ("--line-numbers", "--no-line-numbers"),
            ("--copy", "--no-copy"),
            ("--open", "--no-open"),
            ("--reveal", "--no-reveal"),
            ("--quiet", "--verbose"),
        ] {
            let err = Cli::try_parse_from(["wrapper", "context", positive, negative]).unwrap_err();
            assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
        }
        let help = Cli::try_parse_from(["wrapper", "context", "--help"]).unwrap_err();
        assert_eq!(help.kind(), clap::error::ErrorKind::DisplayHelp);
        assert!(help.to_string().contains("Dry-run plans only"));
        let help_text = help.to_string();
        assert!(help_text.contains("AI text is the default"));
        assert!(help_text.contains("choose --format tagged"));
        assert!(help_text.contains("Both formats are limited to 64 MiB"));
        assert!(matches!(
            Cli::try_parse_from(["wrapper", "list-templates"])
                .unwrap()
                .command,
            Some(Command::ListTemplates)
        ));
        let templates = builtins();
        assert_eq!(templates.len(), 12);
        assert!(templates.iter().any(|t| t.id == "builtin-explanation"));
        assert_eq!(
            templates
                .iter()
                .map(|t| &t.id)
                .collect::<BTreeSet<_>>()
                .len(),
            12
        );
    }

    #[test]
    fn default_settings_and_cli_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("source Ü");
        fs::create_dir(&root).unwrap();
        let settings = resolved(&["--dir", "source Ü"], tmp.path());
        assert_eq!(settings.root, root.canonicalize().unwrap());
        assert_eq!(
            settings.output.path,
            tmp.path().canonicalize().unwrap().join("tags_output.txt")
        );
        let opt = settings.options;
        assert_eq!(opt.select, Select::Auto);
        assert!(opt.recursive && opt.smart_exclusions && opt.respect_gitignore);
        assert!(!opt.line_numbers && !opt.copy && !opt.open && !opt.reveal);
        assert_eq!(opt.format, Format::AiText);
        assert_eq!(opt.duplicates, Duplicates::Detect);
        assert_eq!(opt.summary, Summary::Standard);
        assert_eq!(opt.overwrite, Overwrite::Verified);
        assert_eq!(opt.excerpt_radius, 20);
        assert!(failure(&[], tmp.path()).contains("missing project root"));
        assert!(
            failure(&["--dir", ".", "--output", "unknown/out.txt"], tmp.path())
                .contains("invalid output parent")
        );
        for spelling in ["x/", "x/.", ".", ".."] {
            assert!(failure(&["--dir", ".", "--output", spelling], tmp.path())
                .contains("terminal filename"));
        }
    }

    #[test]
    fn config_origins_list_replacement_and_boolean_presence() {
        let tmp = tempfile::tempdir().unwrap();
        let recipe = tmp.path().join("recipe space");
        fs::create_dir(&recipe).unwrap();
        fs::create_dir(recipe.join("源 dir")).unwrap();
        fs::write(recipe.join("notes Ü.txt"), "synthetic note").unwrap();
        fs::write(tmp.path().join("notes Ü.txt"), "CLI note").unwrap();
        fs::write(
            recipe.join("recipe.toml"),
            r#"
version = 1
dir = "源 dir"
recursive = false
line_numbers = true
copy = true
ext = ["rs", "toml"]
include_file = ["src/é.rs"]
include = []
search = []
task_file = "notes Ü.txt"
detail_rule = ["src/a=b.rs=path-only"]
"#,
        )
        .unwrap();
        let config = "recipe space/recipe.toml";
        let only = resolved(&["--config", config], tmp.path());
        assert_eq!(
            only.output.path,
            recipe.canonicalize().unwrap().join("tags_output.txt")
        );
        assert!(!only.options.recursive && only.options.line_numbers && only.options.copy);
        assert_eq!(only.options.select, Select::Extensions);
        assert_eq!(
            only.extensions,
            BTreeSet::from(["rs".into(), "toml".into()])
        );
        assert_eq!(only.inputs[1].text, "synthetic note");
        assert!(only.options.include.is_empty() && only.queries.is_empty());
        assert_eq!(only.options.detail_rule[0].glob, "src/a=b.rs");
        assert_eq!(only.include_files[0], key(Path::new("src/é.rs")).unwrap());

        let mixed = resolved(
            &[
                "--config",
                config,
                "--recursive",
                "--no-line-numbers",
                "--no-copy",
                "--ext",
                ".JS",
                "--ext",
                "CSS",
                "--task-file",
                "notes Ü.txt",
                "--output",
                "new out.txt",
                "--detail-rule",
                "x=y=z=compact",
            ],
            tmp.path(),
        );
        assert!(mixed.options.recursive && !mixed.options.line_numbers && !mixed.options.copy);
        assert_eq!(
            mixed.extensions,
            BTreeSet::from(["css".into(), "js".into()])
        );
        assert_eq!(mixed.inputs[1].text, "CLI note");
        assert_eq!(
            mixed.output.path,
            tmp.path().canonicalize().unwrap().join("new out.txt")
        );
        assert_eq!(
            mixed.options.detail_rule,
            vec![DetailRule {
                glob: "x=y=z".into(),
                mode: DetailMode::Compact
            }]
        );
        let clear: Raw = toml::from_str("version=1\next=[]\ncopy=false").unwrap();
        assert_eq!(clear.ext, Some(vec![]));
        assert_eq!(clear.copy, Some(false));
        let empty: Raw = toml::from_str("version=1").unwrap();
        assert_eq!(empty.ext, None);
        assert_eq!(empty.copy, None);
    }

    #[test]
    fn explicit_default_search_controls_require_applicable_search() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for (cli, toml) in [
            (&["--search-mode", "content"][..], "search_mode = 'content'"),
            (&["--search-action", "add"], "search_action = 'add'"),
            (&["--search-scope", "project"], "search_scope = 'project'"),
            (&["--ignore-case"], "case_sensitive = false"),
            (&["--no-whole-word"], "whole_word = false"),
            (&["--search-coverage", "full"], "search_coverage = 'full'"),
            (&["--excerpt-radius", "20"], "excerpt_radius = 20"),
        ] {
            let mut flags = vec!["--dir", "."];
            flags.extend_from_slice(cli);
            assert!(failure(&flags, dir).contains("require at least one --search query"));
            fs::write(
                dir.join("context.toml"),
                format!("version = 1\ndir = '.'\nsearch = []\n{toml}"),
            )
            .unwrap();
            assert!(failure(&["--config", "context.toml"], dir)
                .contains("require at least one --search query"));
        }
        assert!(failure(
            &[
                "--dir",
                ".",
                "--search",
                "foo",
                "--search-coverage",
                "full",
                "--excerpt-radius",
                "20"
            ],
            dir,
        )
        .contains("--excerpt-radius requires --search-coverage excerpts"));

        fs::write(
            dir.join("context.toml"),
            "version = 1\ndir = '.'\nsearch = ['foo']\nexcerpt_radius = 20",
        )
        .unwrap();
        assert!(failure(&["--config", "context.toml"], dir)
            .contains("--excerpt-radius requires --search-coverage excerpts"));
        let excerpts = resolved(
            &["--config", "context.toml", "--search-coverage", "excerpts"],
            dir,
        );
        assert_eq!(excerpts.options.excerpt_radius, 20);

        fs::write(
            dir.join("context.toml"),
            "version = 1\ndir = '.'\nsearch = []\nsearch_ext = []",
        )
        .unwrap();
        let cleared = resolved(&["--config", "context.toml"], dir);
        assert!(cleared.queries.is_empty() && cleared.search_extensions.is_empty());
    }

    #[test]
    fn search_batches_and_duplicate_preferences_have_explicit_limits() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut flags = vec!["--dir".to_owned(), ".".to_owned()];
        for index in 0..=MAX_SEARCH_QUERIES {
            flags.extend(["--search".to_owned(), format!("query-{index}")]);
        }
        let references: Vec<_> = flags.iter().map(String::as_str).collect();
        assert!(failure(&references, dir).contains("--search queries"));

        assert!(failure(
            &[
                "--dir",
                ".",
                "--duplicates",
                "detect",
                "--duplicate-prefer",
                "src/main.rs",
            ],
            dir
        )
        .contains("--duplicates omit"));
        let omit = resolved(
            &[
                "--dir",
                ".",
                "--duplicates",
                "omit",
                "--duplicate-prefer",
                "src/main.rs",
            ],
            dir,
        );
        assert_eq!(omit.options.duplicates, Duplicates::Omit);
        assert_eq!(
            omit.duplicate_prefer,
            [RelativeKey::new(Path::new("src/main.rs")).unwrap()]
        );
    }

    #[test]
    fn unsafe_paths_aliases_and_malformed_inputs_fail() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for (data, expected) in [
            ("version=2", "version = 1"),
            ("dir='.'", "version = 1"),
            ("version=1\nunknown=true", "invalid v1 TOML"),
            ("version=1\nrecursive='false'", "invalid v1 TOML"),
        ] {
            fs::write(dir.join("bad.toml"), data).unwrap();
            assert!(failure(&["--config", "bad.toml"], dir).contains(expected));
        }
        fs::write(
            dir.join("recipe.toml"),
            "version=1\ndir='.'\noutput='recipe.toml'",
        )
        .unwrap();
        assert!(failure(&["--config", "recipe.toml"], dir).contains("output aliases"));
        fs::write(dir.join("note.txt"), "note").unwrap();
        fs::hard_link(dir.join("note.txt"), dir.join("note alias.txt")).unwrap();
        assert!(failure(
            &[
                "--dir",
                ".",
                "--task-file",
                "note.txt",
                "--output",
                "note alias.txt"
            ],
            dir
        )
        .contains("output aliases"));
        fs::write(dir.join("invalid.txt"), [0xff]).unwrap();
        assert!(
            failure(&["--dir", ".", "--additional-file", "invalid.txt"], dir)
                .contains("not valid UTF-8")
        );
        fs::write(dir.join("huge.txt"), vec![b' '; MAX_INPUT + 1]).unwrap();
        assert!(failure(&["--dir", ".", "--task-file", "huge.txt"], dir).contains("limit"));
        assert!(
            failure(&["--dir", ".", "--include-file", "../source.rs"], dir)
                .contains("without traversal")
        );
        assert!(failure(&["--dir", ".", "--exclude", "!**/*.rs"], dir).contains("negation"));
        assert!(
            failure(&["--dir", ".", "--select", "all", "--ext", "rs"], dir)
                .contains("require --select extensions")
        );
        assert!(failure(&["--dir", ".", "--dry-run", "--open"], dir).contains("post-actions"));
        assert!(failure(
            &["--dir", ".", "--search", "[", "--search-mode", "regex"],
            dir
        )
        .contains("invalid or oversized"));
    }

    #[test]
    fn listings_and_stores_are_lazy_checked_and_read_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let Invocation::ListGroups(groups) = resolve(parse(&["--list-file-types"]), dir).unwrap()
        else {
            panic!("expected listing");
        };
        assert!(find_filetype_group(&groups, "Rust").is_some());
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        assert!(failure(&["--list-file-types", "--dir", "."], dir).contains("accepts only"));
        assert!(failure(
            &["--list-file-types", "--filetypes-file", "missing.json"],
            dir
        )
        .contains("missing.json"));
        let generated = resolved(
            &[
                "--dir",
                ".",
                "--file-type",
                "rust",
                "--preset",
                "Create Readme",
            ],
            dir,
        );
        assert_eq!(generated.absent_stores.len(), 2);
        assert_eq!(generated.presets.len(), 1);
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        assert!(failure(
            &[
                "--dir",
                ".",
                "--file-type",
                "Rust",
                "--output",
                FILETYPES_FILE
            ],
            dir
        )
        .contains("referenced store"));

        let invalid =
            r#"[{"name":"Rust","extensions":["rs"]},{"name":"RUST","extensions":["txt"]}]"#;
        fs::write(dir.join(FILETYPES_FILE), invalid).unwrap();
        fs::write(dir.join(PRESET_FILE), "{").unwrap();
        resolved(&["--dir", ".", "--ext", "rs"], dir);
        assert!(failure(&["--list-file-types"], dir).contains("ambiguous"));
        assert!(failure(&["--dir", ".", "--preset", "Create Readme"], dir).contains(PRESET_FILE));
        assert_eq!(
            fs::read_to_string(dir.join(FILETYPES_FILE)).unwrap(),
            invalid
        );
        assert_eq!(fs::read_to_string(dir.join(PRESET_FILE)).unwrap(), "{");

        let valid = r#"[{"name":"Rust","extensions":["rs"]}]"#;
        fs::write(dir.join(FILETYPES_FILE), valid).unwrap();
        assert!(failure(
            &[
                "--dir",
                ".",
                "--file-type",
                "Rust",
                "--output",
                FILETYPES_FILE
            ],
            dir
        )
        .contains("output aliases"));
        assert_eq!(fs::read_to_string(dir.join(FILETYPES_FILE)).unwrap(), valid);
    }

    #[test]
    fn runtime_rejects_empty_selection_for_dry_run_and_tagged() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().to_str().unwrap();
        let output = tmp.path().join("out.txt");
        let out = output.to_str().unwrap();
        assert_eq!(
            run(parse(&["--dir", path, "--output", out, "--dry-run"])),
            1
        );
        assert_eq!(
            run(parse(&[
                "--dir", path, "--output", out, "--format", "tagged"
            ])),
            1
        );
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_destination_and_dangling_implicit_store_are_rejected() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("task.txt"), "synthetic").unwrap();
        symlink("task.txt", dir.join("out.txt")).unwrap();
        assert!(failure(
            &[
                "--dir",
                ".",
                "--task-file",
                "task.txt",
                "--output",
                "out.txt"
            ],
            dir
        )
        .contains("unsafe"));
        symlink("missing.json", dir.join(FILETYPES_FILE)).unwrap();
        assert!(failure(&["--list-file-types"], dir).contains("unsafe"));
    }
}
