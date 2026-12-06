//! Factual catalog and delivered coverage metadata.
use crate::{
    catalog::{Entry, EntryKind, EntryState},
    context::{Coverage, RelativeKey},
    detection::DetectionReport,
    generation::{PackageDetail, PackageOptions, Representation},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    Disabled,
    Compact,
    #[default]
    Standard,
    Detailed,
}

impl Mode {
    pub const ALL: [Self; 4] = [
        Self::Disabled,
        Self::Compact,
        Self::Standard,
        Self::Detailed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Compact => "Compact",
            Self::Standard => "Standard",
            Self::Detailed => "Detailed",
        }
    }
}

#[derive(Debug)]
pub(crate) struct CatalogFacts {
    pub rows: Vec<Entry>,
    pub detection: DetectionReport,
}

pub(crate) const START: &str = "[Code File Wrapper Package Metadata v1]\n";
pub(crate) const END: &str = "[End Code File Wrapper Package Metadata]\n\n";
pub(crate) const ROW_SEPARATOR: &str = " — ";

use crate::detection::{LanguageKind as L, ProjectKind as P};
const LANGS: &[&str] = &[
    L::Rust.label(),
    L::TypeScript.label(),
    L::JavaScript.label(),
    L::Python.label(),
    L::CSharp.label(),
    L::FSharp.label(),
    L::VisualBasic.label(),
    L::Go.label(),
    L::Java.label(),
    L::C.label(),
    L::Cpp.label(),
    L::Html.label(),
    L::Css.label(),
    L::Ruby.label(),
];
const PROJECTS: &[&str] = &[
    P::RustCargo.label(),
    P::NodePackage.label(),
    P::NodeWorkspace.label(),
    P::PythonProject.label(),
    P::DotNetProject.label(),
    P::GoModule.label(),
    P::JavaMaven.label(),
    P::JavaGradle.label(),
    P::CMakeProject.label(),
    P::WebFiles.label(),
    P::RubyGem.label(),
    P::DockerComposeConfiguration.label(),
];

pub(crate) fn path(key: &RelativeKey) -> String {
    format!("{:?}", key.as_path())
}

pub(crate) fn row_indent(key: &RelativeKey) -> String {
    "  ".repeat(key.as_path().components().count().min(32))
}

/// Overwrite authorization checks the versioned grammar, not merely a
/// recognizable marker. The legacy source-frame/footer checks are separate.
pub(crate) fn valid_records(body: &str, emitted: &BTreeSet<RelativeKey>) -> bool {
    use regex::Regex;
    use std::sync::LazyLock;
    const Q: &str =
        r#""(?:[^"\\\x00-\x1f\x7f]|\\(?:["\\nrt0]|x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]{1,6}\}))*""#;
    const MODE: &str = "(?:Full source|Compact source|Code outline|Public interface|Path only)";
    static PROJECT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"^  Project: (?:{Q}|\(directory root\))$")).unwrap());
    static COUNTS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^  Selected: (\d+); emitted bodies: (\d+); aliases: (\d+); selected not delivered: (\d+)$").unwrap()
    });
    static ALIAS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"^  Alias ({Q}) -> ({Q})$")).unwrap());
    static INCLUDED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"^  Included: ({Q}) \({MODE}(?:, excerpts)?\)$")).unwrap()
    });
    static ROW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"^(?:  ){{1,32}}({Q}){ROW_SEPARATOR}(supplied {MODE} \((?:whole-file|excerpt) selection\)(?:; fallback: [A-Za-z0-9 ,.;()/-]+)?|listed; no source supplied: Path only \((?:whole-file|excerpt) selection\)|duplicate alias \(see mapping below\)|selected; skipped / not supplied \((?:unavailable|path is not UTF-8|temporary artifact|source unavailable or read failed|unsupported encoding|read failure|prior wrapper artifact)\)|pruned; descendant contents and count unknown|excluded; not supplied|read failure; not supplied|directory|unselected; not supplied)$")).unwrap()
    });
    static SIZE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:  ){2,33}Catalog size: [0-9]+ bytes$").unwrap());
    static EVIDENCE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"^  Evidence: ({Q})$")).unwrap());
    static PROJECT_EVIDENCE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"^  Project evidence: ({Q}) \(([^()]*)\)$")).unwrap()
    });
    static DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"^    (?:(?:workspace\.|target\.(?:{Q}|\[target exceeds display limit\])\.)?(?:dependencies|dev-dependencies|build-dependencies|devDependencies|optionalDependencies|peerDependencies): (?:{Q}|\[dependency name exceeds display limit\]) = (?:scalar declaration \(value withheld\)|unrecognized declaration value|structured declaration|workspace = true \(unresolved\)|(?:workspace|path|git) declaration \(unresolved\)|version declared)(?:, (?:path declaration \(unresolved\)|git declaration \(unresolved\)|version declared))*|Dependency declarations unavailable \((?:invalid or unsupported manifest|unreadable, changed or oversized)\)|No supported dependency declarations found|Declaration listing capped at 64 entries)$")).unwrap()
    });
    if emitted.is_empty() || !body.ends_with('\n') || body.contains('\r') {
        return false;
    }
    let emitted_paths: BTreeSet<_> = emitted.iter().map(path).collect();
    let mut lines = body.lines().peekable();
    let mut expected_aliases = None;
    let mut tree_aliases = None;
    if lines.peek().is_some_and(|line| PROJECT.is_match(line)) {
        lines.next();
        if !labels(lines.next(), "  Project types: ", PROJECTS)
            || !labels(lines.next(), "  Detected languages: ", LANGS)
        {
            return false;
        }
        let Some(counts) = lines.next().and_then(|line| COUNTS.captures(line)) else {
            return false;
        };
        let parse = |i: usize| counts[i].parse::<usize>().ok();
        let (Some(selected), Some(bodies), Some(aliases), Some(skipped)) =
            (parse(1), parse(2), parse(3), parse(4))
        else {
            return false;
        };
        if bodies != emitted.len()
            || bodies
                .checked_add(aliases)
                .and_then(|n| n.checked_add(skipped))
                != Some(selected)
        {
            return false;
        }
        expected_aliases = Some(aliases);
        let mut included = BTreeSet::new();
        while let Some(m) = lines.peek().and_then(|line| INCLUDED.captures(line)) {
            if !emitted_paths.contains(&m[1]) || !included.insert(m.get(1).unwrap().as_str()) {
                return false;
            }
            lines.next();
        }
        if !included.is_empty() && included.len() != emitted.len() {
            return false;
        }
        if included.is_empty() {
            let mut rows = BTreeSet::new();
            let mut delivered = 0;
            let mut skipped_rows = 0;
            let mut alias_rows = BTreeSet::new();
            while let Some(m) = lines.peek().and_then(|line| ROW.captures(line)) {
                let (key, status) = (m.get(1).unwrap().as_str(), m.get(2).unwrap().as_str());
                let supplied = status.starts_with("supplied ") || status.starts_with("listed; ");
                if metadata_key(key).is_none()
                    || !rows.insert(key)
                    || supplied != emitted_paths.contains(key)
                {
                    return false;
                }
                delivered += usize::from(supplied);
                skipped_rows += usize::from(status.starts_with("selected; skipped "));
                if status.starts_with("duplicate alias ") {
                    alias_rows.insert(key);
                }
                if let Some((_, reason)) = status.split_once("; fallback: ") {
                    if !valid_fallback(reason) {
                        return false;
                    }
                }
                lines.next();
                if lines.peek().is_some_and(|line| SIZE.is_match(line)) {
                    lines.next();
                }
            }
            if delivered != bodies || alias_rows.len() != aliases || skipped_rows != skipped {
                return false;
            }
            tree_aliases = Some(alias_rows);
            if lines.peek()
                == Some(
                    &"  Manifest declarations only (not resolved; other ecosystems unsupported):",
                )
            {
                lines.next();
                let mut paths = 0;
                let mut previous = None;
                while let Some(m) = lines.peek().and_then(|line| EVIDENCE.captures(line)) {
                    let Some(key) = metadata_key(&m[1]) else {
                        return false;
                    };
                    if !matches!(
                        key.as_path().file_name().and_then(|n| n.to_str()),
                        Some("Cargo.toml" | "package.json")
                    ) || !rows.contains(&m[1])
                        || previous.as_ref().is_some_and(|old| old >= &key)
                    {
                        return false;
                    }
                    // The renderer iterates a BTreeMap<RelativeKey, _>. Quoting
                    // and escaping are display-only, not a sort key.
                    previous = Some(key);
                    lines.next();
                    paths += 1;
                    let mut declarations = 0;
                    while lines.peek().is_some_and(|line| DECLARATION.is_match(line)) {
                        lines.next();
                        declarations += 1;
                    }
                    if paths > 32 || !(1..=65).contains(&declarations) {
                        return false;
                    }
                }
                if lines.peek()
                    == Some(&"  Only the first 32 supported manifest paths were inspected.")
                {
                    if paths != 32 {
                        return false;
                    }
                    lines.next();
                }
                while let Some(m) = lines
                    .peek()
                    .and_then(|line| PROJECT_EVIDENCE.captures(line))
                {
                    if metadata_key(&m[1]).is_none() || !PROJECTS.contains(&&m[2]) {
                        return false;
                    }
                    lines.next();
                }
            }
        }
    }
    let mut aliases = BTreeSet::new();
    for line in lines {
        let Some(m) = ALIAS.captures(line) else {
            return false;
        };
        let (alias, target) = (m.get(1).unwrap().as_str(), &m[2]);
        if emitted_paths.contains(alias)
            || !emitted_paths.contains(target)
            || !valid_alias_path(alias)
            || !aliases.insert(alias)
        {
            return false;
        }
    }
    tree_aliases.is_none_or(|rows| rows == aliases)
        && expected_aliases.map_or(!aliases.is_empty(), |count| count == aliases.len())
}

pub(crate) fn valid_fallback(reason: &str) -> bool {
    matches!(reason,
        "No syntax adapter for this file; only Rust (.rs) supports this mode"
        | "Rust syntax byte limit exceeded; text fallback"
        | "Rust parse failed; text fallback"
        | "Rust syntax complexity limit exceeded; text fallback"
        | "Rust contains syntax not supported by this transformation"
        | "An omitted implementation contains comments, literals or macro syntax"
        | "Omitted Rust syntax may contain a macro; expansion is not analyzed"
        | "Rust macro visibility cannot be determined syntactically"
        | "Rust has an unknown or non-inert attribute; cannot safely omit possible attribute macro input"
    )
}

fn labels(line: Option<&str>, prefix: &str, allowed: &[&str]) -> bool {
    line.and_then(|line| line.strip_prefix(prefix))
        .is_some_and(|list| {
            list.is_empty() || list.split(", ").all(|label| allowed.contains(&label))
        })
}

fn valid_alias_path(quoted: &str) -> bool {
    metadata_key(quoted).is_some_and(|key| {
        key.as_path().to_str().is_some()
            && !key
                .as_path()
                .components()
                .any(crate::file_ops::is_git_component)
    })
}

fn metadata_key(quoted: &str) -> Option<RelativeKey> {
    // Decode the formatter's native Debug spelling, including display-only
    // non-UTF-8 catalog keys, then require canonical root-relative spelling.
    let mut units = Vec::new();
    let mut chars = quoted[1..quoted.len() - 1].chars();
    while let Some(c) = chars.next() {
        let decoded = if c != '\\' {
            c as u32
        } else {
            match chars.next() {
                Some(c @ ('\\' | '"')) => c as u32,
                Some('n') => u32::from(b'\n'),
                Some('r') => u32::from(b'\r'),
                Some('t') => u32::from(b'\t'),
                Some('0') => 0,
                Some('x') => {
                    0x110000 + chars.next()?.to_digit(16)? * 16 + chars.next()?.to_digit(16)?
                }
                Some('u') if chars.next() == Some('{') => {
                    let digits = chars.by_ref().take_while(|&c| c != '}').collect::<String>();
                    let value = u32::from_str_radix(&digits, 16).ok()?;
                    if value > 0x10ffff {
                        return None;
                    }
                    value
                }
                _ => return None,
            }
        };
        units.push(decoded);
    }
    #[cfg(unix)]
    let value = {
        use std::os::unix::ffi::OsStringExt;
        let mut bytes = Vec::new();
        for unit in units {
            if let Some(byte) = unit.checked_sub(0x110000) {
                bytes.push(u8::try_from(byte).ok()?);
            } else {
                bytes.extend_from_slice(char::from_u32(unit)?.encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
        std::ffi::OsString::from_vec(bytes)
    };
    #[cfg(windows)]
    let value = {
        use std::os::windows::ffi::OsStringExt;
        let mut wide = Vec::new();
        for unit in units {
            if (0xd800..=0xdfff).contains(&unit) {
                wide.push(unit as u16);
            } else {
                wide.extend_from_slice(char::from_u32(unit)?.encode_utf16(&mut [0; 2]));
            }
        }
        std::ffi::OsString::from_wide(&wide)
    };
    #[cfg(not(any(unix, windows)))]
    let value = units
        .into_iter()
        .map(char::from_u32)
        .collect::<Option<String>>()?;
    let key = RelativeKey::new(std::path::Path::new(&value)).ok()?;
    (path(&key) == quoted).then_some(key)
}

pub(crate) fn write(
    mut out: impl Write,
    options: &PackageOptions,
    project_name: Option<&std::ffi::OsStr>,
    entries: &BTreeMap<RelativeKey, Representation>,
    manifests: &BTreeMap<RelativeKey, Vec<String>>,
    detail: &PackageDetail,
    cancel: &crate::context::Cancellation,
) -> io::Result<()> {
    let mode = options.mode;
    let facts = &options.facts;
    if mode == Mode::Disabled && detail.aliases.is_empty() {
        return Ok(());
    }
    out.write_all(START.as_bytes())?;
    if mode != Mode::Disabled {
        let name =
            project_name.map_or_else(|| "(directory root)".into(), |name| format!("{name:?}"));
        writeln!(out, "  Project: {name}")?;
        writeln!(
            out,
            "  Project types: {}",
            facts
                .detection
                .projects
                .iter()
                .map(|p| p.label())
                .collect::<Vec<_>>()
                .join(", ")
        )?;
        writeln!(
            out,
            "  Detected languages: {}",
            facts
                .detection
                .languages
                .iter()
                .map(|p| p.label())
                .collect::<Vec<_>>()
                .join(", ")
        )?;
        writeln!(
            out,
            "  Selected: {}; emitted bodies: {}; aliases: {}; selected not delivered: {}",
            entries.len(),
            detail.files.len(),
            detail.aliases.len(),
            entries
                .len()
                .saturating_sub(detail.files.len() + detail.aliases.len())
        )?;
        if mode == Mode::Compact {
            for (key, stats) in &detail.files {
                cancel.check()?;
                let coverage = if matches!(entries[key].coverage, Coverage::Excerpts { .. }) {
                    ", excerpts"
                } else {
                    ""
                };
                writeln!(
                    out,
                    "  Included: {} ({}{coverage})",
                    path(key),
                    stats.actual.label()
                )?;
            }
        } else {
            let mut rows: Vec<_> = facts.rows.iter().collect();
            rows.sort_unstable_by(|left, right| left.key.cmp(&right.key));
            for row in rows {
                cancel.check()?;
                let key = &row.key;
                let indent = row_indent(key);
                let status = if let Some(stats) = detail.files.get(key) {
                    let coverage = match entries[key].coverage {
                        Coverage::Full => "whole-file selection",
                        Coverage::Excerpts { .. } => "excerpt selection",
                    };
                    let action = if stats.actual == crate::context::Detail::PathOnly {
                        "listed; no source supplied:"
                    } else {
                        "supplied"
                    };
                    format!(
                        "{action} {} ({coverage}){}",
                        stats.actual.label(),
                        stats
                            .fallback
                            .map_or(String::new(), |why| format!("; fallback: {why}"))
                    )
                } else if detail.aliases.contains_key(key) {
                    "duplicate alias (see mapping below)".into()
                } else if entries.contains_key(key) {
                    format!(
                        "selected; skipped / not supplied ({})",
                        detail.skips.get(key).copied().unwrap_or("unavailable")
                    )
                } else {
                    match row.state {
                        EntryState::Pruned => "pruned; descendant contents and count unknown",
                        EntryState::Excluded => "excluded; not supplied",
                        EntryState::Unreadable => "read failure; not supplied",
                        EntryState::Admitted if row.kind == EntryKind::Directory => "directory",
                        EntryState::Admitted => "unselected; not supplied",
                    }
                    .into()
                };
                writeln!(out, "{indent}{}{ROW_SEPARATOR}{status}", path(key))?;
                if mode == Mode::Detailed {
                    if let Some(bytes) = row.bytes {
                        writeln!(out, "{indent}  Catalog size: {bytes} bytes")?;
                    }
                }
            }
        }
        if mode == Mode::Detailed {
            writeln!(
                out,
                "  Manifest declarations only (not resolved; other ecosystems unsupported):"
            )?;
            for (key, declarations) in manifests {
                cancel.check()?;
                writeln!(out, "  Evidence: {}", path(key))?;
                for declaration in declarations {
                    writeln!(out, "    {declaration}")?;
                }
            }
            if detail.manifest_evidence_capped {
                writeln!(
                    out,
                    "  Only the first 32 supported manifest paths were inspected."
                )?;
            }
            for evidence in &facts.detection.evidence {
                cancel.check()?;
                if let crate::detection::RecommendationReason::ProjectMarker(project) =
                    &evidence.reason
                {
                    writeln!(
                        out,
                        "  Project evidence: {} ({})",
                        path(&evidence.path),
                        project.label()
                    )?;
                }
            }
        }
    }
    for (alias, representative) in &detail.aliases {
        cancel.check()?;
        writeln!(out, "  Alias {} -> {}", path(alias), path(representative))?;
    }
    out.write_all(END.as_bytes())
}

pub(crate) const MANIFEST_LIMIT: usize = 64 * 1024;

pub(crate) fn manifest_rows<'a>(
    facts: &'a CatalogFacts,
    cancel: &crate::context::Cancellation,
) -> io::Result<(Vec<&'a Entry>, bool)> {
    let mut rows = BTreeMap::new();
    let mut capped = false;
    for row in &facts.rows {
        cancel.check()?;
        if row.kind == EntryKind::File
            && row.state == EntryState::Admitted
            && matches!(
                row.key.as_path().file_name().and_then(|s| s.to_str()),
                Some("Cargo.toml" | "package.json")
            )
        {
            rows.insert(&row.key, row);
            if rows.len() > 32 {
                rows.pop_last();
                capped = true;
            }
        }
    }
    Ok((rows.into_values().collect(), capped))
}

pub(crate) struct Declarations {
    pub lines: Vec<String>,
    pub complete: bool,
}

pub(crate) fn declarations(name: &str, text: &str) -> Declarations {
    const GROUPS: &[&str] = &[
        "dependencies",
        "dev-dependencies",
        "build-dependencies",
        "devDependencies",
        "optionalDependencies",
        "peerDependencies",
    ];
    let value: Option<serde_json::Value> = match name {
        "package.json" => serde_json::from_str(text).ok(),
        "Cargo.toml" => text
            .parse::<toml::Table>()
            .ok()
            .and_then(|t| serde_json::to_value(t).ok()),
        _ => None,
    };
    let Some(value) = value.filter(|value| value.is_object()) else {
        return Declarations {
            lines: vec![
                "Dependency declarations unavailable (invalid or unsupported manifest)".into(),
            ],
            complete: false,
        };
    };
    let mut result = Vec::new();
    let mut add = |prefix: &str, value: &serde_json::Value| {
        for group in GROUPS {
            if let Some(deps) = value.get(group).and_then(|v| v.as_object()) {
                for (key, value) in deps {
                    if result.len() == 64 {
                        return;
                    }
                    let key = if key.len() <= 256 {
                        format!("{key:?}")
                    } else {
                        "[dependency name exceeds display limit]".into()
                    };
                    let kind = if let Some(s) = value.as_str() {
                        if s.starts_with("workspace:") {
                            "workspace declaration (unresolved)".into()
                        } else if s.starts_with("file:") || s.starts_with("link:") {
                            "path declaration (unresolved)".into()
                        } else {
                            "scalar declaration (value withheld)".into()
                        }
                    } else if let Some(table) = value.as_object() {
                        let mut fields = Vec::new();
                        if table.get("workspace").and_then(|v| v.as_bool()) == Some(true) {
                            fields.push("workspace = true (unresolved)");
                        }
                        if table.contains_key("path") {
                            fields.push("path declaration (unresolved)");
                        }
                        if table.contains_key("git") {
                            fields.push("git declaration (unresolved)");
                        }
                        if table.contains_key("version") {
                            fields.push("version declared");
                        }
                        if fields.is_empty() {
                            "structured declaration".into()
                        } else {
                            fields.join(", ")
                        }
                    } else {
                        "unrecognized declaration value".into()
                    };
                    result.push(format!("{prefix}{group}: {key} = {kind}"));
                }
            }
        }
    };
    add("", &value);
    if name == "Cargo.toml" {
        if let Some(workspace) = value.get("workspace") {
            add("workspace.", workspace);
        }
        if let Some(targets) = value.get("target").and_then(|t| t.as_object()) {
            for (target, table) in targets {
                let target = if target.len() <= 256 {
                    format!("{target:?}")
                } else {
                    "[target exceeds display limit]".into()
                };
                add(&format!("target.{target}."), table);
            }
        }
    }
    let complete = result.len() < 64;
    if result.is_empty() {
        result.push("No supported dependency declarations found".into());
    } else if result.len() == 64 {
        result.push("Declaration listing capped at 64 entries".into());
    }
    Declarations {
        lines: result,
        complete,
    }
}
