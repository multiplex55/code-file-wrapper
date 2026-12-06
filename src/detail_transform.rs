//! Source representation is a set of original byte ranges plus synthetic labels.
//! The renderer never reconstructs Rust from tokens.
use crate::{
    context::{Cancellation, Coverage, Detail, OriginalLines},
    source_span,
};
use std::{borrow::Cow, io, ops::Range, path::Path};
use syn::{spanned::Spanned, Item, Visibility};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SourceSize {
    pub bytes: usize,
    pub lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DetailStats {
    pub requested: Detail,
    pub actual: Detail,
    pub fallback: Option<&'static str>,
    /// Source bytes/physical lines within selected coverage, not the entire file.
    pub before: SourceSize,
    pub after: SourceSize,
    pub overhead_bytes: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Fragment {
    Source {
        bytes: Range<usize>,
        lines: OriginalLines,
    },
    Label(String),
    Coverage {
        lines: OriginalLines,
        selected: bool,
        legacy: String,
    },
    Cut {
        bytes: Range<usize>,
        lines: OriginalLines,
        reason: &'static str,
        legacy: String,
    },
}

pub(crate) struct Representation {
    pub fragments: Vec<Fragment>,
    pub stats: DetailStats,
}

pub(crate) fn supports_rust(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("rs"))
}

struct Cut {
    bytes: Range<usize>,
    reason: &'static str,
}

struct RustCuts<'a> {
    text: &'a str,
    offset: usize,
    cuts: Vec<Cut>,
}

type TransformResult = Result<(), &'static str>;
const UNSUPPORTED: &str = "Rust contains syntax not supported by this transformation";
const PROTECTED: &str = "An omitted implementation contains comments, literals or macro syntax";

impl RustCuts<'_> {
    fn bytes(&self, span: proc_macro2::Span) -> Range<usize> {
        let range = span.byte_range();
        range.start + self.offset..range.end + self.offset
    }

    fn cut(&mut self, bytes: Range<usize>, reason: &'static str) -> TransformResult {
        if bytes.is_empty() {
            return Ok(());
        }
        self.text.get(bytes.clone()).ok_or(UNSUPPORTED)?;
        self.cuts.push(Cut { bytes, reason });
        Ok(())
    }

    fn body(&mut self, block: &syn::Block) -> TransformResult {
        self.braced_implementation(&block.brace_token, "implementation")
    }

    fn braced_implementation(
        &mut self,
        braces: &syn::token::Brace,
        reason: &'static str,
    ) -> TransformResult {
        let open = self.bytes(braces.span.open());
        let close = self.bytes(braces.span.close());
        let bytes = open.end..close.start;
        let source = self.text.get(bytes.clone()).ok_or(UNSUPPORTED)?;
        if source.trim().is_empty() {
            return Ok(());
        }
        self.omit_implementation(bytes, reason)
    }

    fn implementation(&mut self, bytes: Range<usize>) -> TransformResult {
        self.omit_implementation(bytes, "implementation")
    }

    fn omit_implementation(
        &mut self,
        bytes: Range<usize>,
        reason: &'static str,
    ) -> TransformResult {
        let source = self.text.get(bytes.clone()).ok_or(UNSUPPORTED)?;
        if has_protected_text(source) {
            return Err(PROTECTED);
        }
        self.cut(bytes, reason)
    }

    fn omit(&mut self, span: proc_macro2::Span, reason: &'static str) -> TransformResult {
        let bytes = self.bytes(span);
        // A private module/item can contain macro definitions/invocations whose
        // expansion we cannot classify. Do not silently hide them.
        if self
            .text
            .get(bytes.clone())
            .ok_or(UNSUPPORTED)?
            .contains('!')
        {
            return Err("Omitted Rust syntax may contain a macro; expansion is not analyzed");
        }
        self.cut(bytes, reason)
    }

    fn items(&mut self, items: &[Item], public: bool) -> TransformResult {
        for item in items {
            let vis = match item {
                Item::Const(i) => Some(&i.vis),
                Item::Enum(i) => Some(&i.vis),
                Item::ExternCrate(i) => Some(&i.vis),
                Item::Fn(i) => Some(&i.vis),
                Item::Mod(i) => Some(&i.vis),
                Item::Static(i) => Some(&i.vis),
                Item::Struct(i) => Some(&i.vis),
                Item::Trait(i) => Some(&i.vis),
                Item::TraitAlias(i) => Some(&i.vis),
                Item::Type(i) => Some(&i.vis),
                Item::Union(i) => Some(&i.vis),
                Item::Use(i) => Some(&i.vis),
                Item::ForeignMod(_) | Item::Impl(_) | Item::Macro(_) => None,
                _ => return Err(UNSUPPORTED),
            };
            if public {
                if let Some(reason) = vis.and_then(nonpublic_reason) {
                    self.omit(item.span(), reason)?;
                    continue;
                }
            }
            match item {
                Item::Fn(i) => self.body(&i.block)?,
                Item::Const(i) => self.implementation(self.bytes(i.expr.span()))?,
                Item::Static(i) => self.implementation(self.bytes(i.expr.span()))?,
                Item::Mod(i) => {
                    if let Some((_, items)) = &i.content {
                        self.items(items, public)?;
                    }
                }
                Item::Impl(i) => {
                    if public && i.trait_.is_some() {
                        self.braced_implementation(&i.brace_token, "trait implementation body")?;
                        continue;
                    }
                    if public
                        && !i.items.iter().any(|member| match member {
                            syn::ImplItem::Const(m) => is_public(&m.vis),
                            syn::ImplItem::Fn(m) => is_public(&m.vis),
                            syn::ImplItem::Type(m) => is_public(&m.vis),
                            _ => false,
                        })
                    {
                        self.omit(
                            item.span(),
                            "implementation with no unrestricted public members",
                        )?;
                        continue;
                    }
                    for member in &i.items {
                        match member {
                            syn::ImplItem::Fn(m) if !public || is_public(&m.vis) => {
                                self.body(&m.block)?
                            }
                            syn::ImplItem::Const(m) if !public || is_public(&m.vis) => {
                                self.implementation(self.bytes(m.expr.span()))?
                            }
                            syn::ImplItem::Type(m) if !public || is_public(&m.vis) => {}
                            syn::ImplItem::Macro(_) if !public => {}
                            syn::ImplItem::Verbatim(_) => return Err(UNSUPPORTED),
                            _ if public => {
                                self.omit(member.span(), "nonpublic implementation member")?
                            }
                            _ => return Err(UNSUPPORTED),
                        }
                    }
                }
                Item::Trait(i) => {
                    for member in &i.items {
                        match member {
                            syn::TraitItem::Fn(m) => {
                                if let Some(block) = &m.default {
                                    self.body(block)?;
                                }
                            }
                            syn::TraitItem::Const(m) => {
                                if let Some((_, expr)) = &m.default {
                                    self.implementation(self.bytes(expr.span()))?;
                                }
                            }
                            syn::TraitItem::Type(_) | syn::TraitItem::Macro(_) => {}
                            _ => return Err(UNSUPPORTED),
                        }
                    }
                }
                Item::Struct(i) if public => self.fields(&i.fields)?,
                Item::Union(i) if public => {
                    for field in &i.fields.named {
                        if let Some(reason) = nonpublic_reason(&field.vis) {
                            self.omit(field.span(), reason)?;
                        }
                    }
                }
                Item::ForeignMod(i) if public => {
                    for member in &i.items {
                        let vis = match member {
                            syn::ForeignItem::Fn(m) => &m.vis,
                            syn::ForeignItem::Static(m) => &m.vis,
                            syn::ForeignItem::Type(m) => &m.vis,
                            _ => return Err(UNSUPPORTED),
                        };
                        if let Some(reason) = nonpublic_reason(vis) {
                            self.omit(member.span(), reason)?;
                        }
                    }
                }
                Item::Macro(_) if public => {
                    return Err("Rust macro visibility cannot be determined syntactically")
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn fields(&mut self, fields: &syn::Fields) -> TransformResult {
        for field in fields {
            if let Some(reason) = nonpublic_reason(&field.vis) {
                self.omit(field.span(), reason)?;
            }
        }
        Ok(())
    }

    fn compact(&mut self, items: &[Item]) -> TransformResult {
        for pair in items.windows(2) {
            let start = self.bytes(pair[0].span()).end;
            let end = self.bytes(pair[1].span()).start;
            let gap = self.text.get(start..end).ok_or(UNSUPPORTED)?;
            // Only entire blank physical lines between parsed top-level items.
            // No comments, tokens, next-item indentation, or CRLF splits.
            if gap
                .bytes()
                .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            {
                if let Some((first, last)) = gap.find('\n').zip(gap.rfind('\n')) {
                    if first < last {
                        self.cut(
                            start + first + 1..start + last + 1,
                            "blank lines between Rust items",
                        )?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn is_public(vis: &Visibility) -> bool {
    matches!(vis, Visibility::Public(_))
}

fn nonpublic_reason(vis: &Visibility) -> Option<&'static str> {
    match vis {
        Visibility::Restricted(_) => Some("restricted visibility"),
        Visibility::Inherited => Some("nonpublic declaration"),
        Visibility::Public(_) => None,
    }
}

pub(crate) fn valid_cut_reason(mode: Detail, reason: &str) -> bool {
    match mode {
        Detail::Compact => reason == "blank lines between Rust items",
        Detail::Outline => reason == "implementation",
        Detail::PublicInterface => matches!(
            reason,
            "implementation"
                | "trait implementation body"
                | "implementation with no unrestricted public members"
                | "nonpublic implementation member"
                | "restricted visibility"
                | "nonpublic declaration"
        ),
        _ => false,
    }
}

fn has_protected_text(source: &str) -> bool {
    source.contains("//") || source.contains("/*") || source.contains(['"', '\'', '!'])
}

fn cuts(path: &Path, text: &str, mode: Detail) -> Result<Vec<Cut>, &'static str> {
    if !mode.requires_rust() {
        return Ok(Vec::new());
    }
    if !supports_rust(path) {
        return Err("No syntax adapter for this file; only Rust (.rs) supports this mode");
    }
    let (ast, offset) = crate::rust_syntax::parse(text)?;
    let mut visitor = RustCuts {
        text,
        offset,
        cuts: Vec::new(),
    };
    match mode {
        Detail::Compact => visitor.compact(&ast.items)?,
        Detail::Outline | Detail::PublicInterface => {
            visitor.items(&ast.items, mode == Detail::PublicInterface)?
        }
        _ => unreachable!("only Rust transformations reach this branch"),
    }
    visitor.cuts.sort_unstable_by_key(|cut| cut.bytes.start);
    if visitor
        .cuts
        .windows(2)
        .any(|pair| pair[0].bytes.end > pair[1].bytes.start)
    {
        return Err(UNSUPPORTED);
    }
    // An attribute macro can consume its entire annotated item (or the crate
    // for inner attributes), not just the attribute's token span. Stay
    // conservative for the file rather than guessing macro ownership.
    if !visitor.cuts.is_empty() && crate::rust_syntax::may_have_attribute_macro_input(&ast) {
        return Err("Rust has an unknown or non-inert attribute; cannot safely omit possible attribute macro input");
    }
    Ok(visitor.cuts)
}

pub(crate) const PUBLIC_NOTE: &str = "Syntactic public view: unrestricted pub through public inline modules; trait members, declared trait impl headers, public fields and public inherent members shown. No target-type reachability, cfg evaluation, re-export resolution or macro expansion.";

pub(crate) fn represent(
    path: &Path,
    tag: &str,
    text: &str,
    coverage: &Coverage,
    requested: Detail,
    cancel: &Cancellation,
) -> io::Result<Representation> {
    if matches!(coverage, Coverage::Excerpts { .. }) && !requested.accepts_excerpts() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "This detail mode requires explicit whole-file coverage",
        ));
    }
    let (actual, fallback, cuts) = match cuts(path, text, requested) {
        Ok(cuts) => (requested, None, cuts),
        Err(reason) => (Detail::Full, Some(reason), Vec::new()),
    };
    let mut starts = Vec::new();
    let index_lines = !cuts.is_empty() || matches!(coverage, Coverage::Excerpts { .. });
    let mut line_count = 0;
    for (line, bytes, _) in source_span::lines(text) {
        if line % 256 == 0 {
            cancel.check()?;
        }
        line_count = line;
        if index_lines {
            starts.push(bytes.start);
        }
    }
    let excerpts = match coverage {
        Coverage::Full => None,
        Coverage::Excerpts { lines, .. } => Some(lines.as_slice()),
    };
    let selected: Vec<_> = match excerpts {
        Some(lines) => lines.to_vec(),
        None if line_count == 0 => Vec::new(),
        None => vec![source_span::range(1, line_count)],
    };
    let mut result = Representation {
        fragments: Vec::new(),
        stats: DetailStats {
            requested,
            actual,
            fallback,
            before: SourceSize::default(),
            after: SourceSize::default(),
            overhead_bytes: 0,
        },
    };
    let fragments = &mut result.fragments;
    let label = |message: &str| format!("[{tag}: {message}]");
    let coverage_marker = |first, last, selected| {
        let kind = if selected { "original" } else { "omitted" };
        Fragment::Coverage {
            lines: source_span::range(first, last),
            selected,
            legacy: label(&format!("{kind} lines {first}-{last}")),
        }
    };
    if let Some(reason) = fallback {
        fragments.push(Fragment::Label(label(&format!(
            "requested {}; using Full source: {reason}",
            requested.label()
        ))));
    } else if actual == Detail::PublicInterface {
        fragments.push(Fragment::Label(label(PUBLIC_NOTE)));
    }
    if actual == Detail::PathOnly {
        fragments.push(Fragment::Label(label(&format!(
            "Path only; contents not included ({} bytes, {line_count} physical lines in file)",
            text.len()
        ))));
    }
    if !index_lines {
        result.stats.before = SourceSize {
            bytes: text.len(),
            lines: line_count,
        };
        if actual != Detail::PathOnly && line_count > 0 {
            result.stats.after = result.stats.before;
            fragments.push(Fragment::Source {
                bytes: 0..text.len(),
                lines: source_span::range(1, line_count),
            });
        }
        return Ok(result);
    }
    let line_at = |byte| starts.partition_point(|&start| start <= byte);
    let mut first_uncovered = 1;
    let mut next_cut = 0;
    let mut last_counted = 0;
    for range in selected {
        cancel.check()?;
        let first = range.first.get();
        let last = range.last.get();
        if first > last || last > starts.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "range exceeds original source",
            ));
        }
        let start = starts[first - 1];
        let end = starts.get(last).copied().unwrap_or(text.len());
        result.stats.before.bytes += end - start;
        result.stats.before.lines += last - first + 1;
        if excerpts.is_some() {
            if first_uncovered < first {
                fragments.push(coverage_marker(first_uncovered, first - 1, false));
            }
            fragments.push(coverage_marker(first, last, true));
        }
        first_uncovered = last + 1;
        if actual == Detail::PathOnly {
            continue;
        }
        let mut cursor = start;
        while let Some(cut) = cuts.get(next_cut).filter(|cut| cut.bytes.start < end) {
            if cut.bytes.end <= cursor {
                next_cut += 1;
                continue;
            }
            let from = cut.bytes.start.max(cursor);
            let to = cut.bytes.end.min(end);
            push_source(
                fragments,
                &mut result.stats.after,
                &mut last_counted,
                line_at,
                cursor..from,
            );
            let (first, last) = (line_at(from), line_at(to - 1));
            fragments.push(Fragment::Cut {
                bytes: from..to,
                lines: source_span::range(first, last),
                reason: cut.reason,
                legacy: label(&format!(
                    "omitted {} (original lines {first}-{last})",
                    cut.reason
                )),
            });
            cursor = to;
            if cut.bytes.end > end {
                break;
            }
            next_cut += 1;
        }
        push_source(
            fragments,
            &mut result.stats.after,
            &mut last_counted,
            line_at,
            cursor..end,
        );
    }
    if excerpts.is_some() && first_uncovered <= starts.len() {
        fragments.push(coverage_marker(first_uncovered, starts.len(), false));
    }
    Ok(result)
}

fn push_source(
    fragments: &mut Vec<Fragment>,
    size: &mut SourceSize,
    last_counted: &mut usize,
    line_at: impl Fn(usize) -> usize,
    bytes: Range<usize>,
) {
    if bytes.is_empty() {
        return;
    }
    let first = line_at(bytes.start);
    let last = line_at(bytes.end - 1);
    size.bytes += bytes.len();
    size.lines += (last + 1).saturating_sub(first.max(*last_counted + 1));
    *last_counted = last;
    fragments.push(Fragment::Source {
        bytes,
        lines: source_span::range(first, last),
    });
}

impl Representation {
    pub(crate) fn check_preview_size(
        &self,
        annotate: bool,
        framed: bool,
        cancel: &Cancellation,
    ) -> io::Result<()> {
        let mut upper = 0usize;
        for fragment in &self.fragments {
            cancel.check()?;
            let bytes = match fragment {
                Fragment::Source { bytes, lines } if annotate => bytes
                    .len()
                    .saturating_add((lines.last.get() - lines.first.get() + 1).saturating_mul(24)),
                Fragment::Source { bytes, .. } => bytes.len(),
                Fragment::Label(text)
                | Fragment::Coverage { legacy: text, .. }
                | Fragment::Cut { legacy: text, .. } => text.len() + 2,
            };
            upper = upper
                .saturating_add(bytes)
                .saturating_add(if framed { 160 } else { 0 });
            if upper > 16 * 1024 * 1024 {
                return Err(crate::publication::PreviewBudget::limit(
                    "a rendered representation exceeds the 16 MiB preview work limit",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn render<'a>(
        &self,
        text: &'a str,
        annotate: bool,
        cancel: &Cancellation,
    ) -> io::Result<Cow<'a, str>> {
        cancel.check()?;
        if !annotate {
            match self.fragments.as_slice() {
                [] => return Ok(Cow::Borrowed("")),
                [Fragment::Source { bytes, .. }] => return Ok(Cow::Borrowed(&text[bytes.clone()])),
                _ => {}
            }
        }
        let mut out = String::new();
        for fragment in &self.fragments {
            cancel.check()?;
            match fragment {
                Fragment::Source { bytes, lines } if annotate => {
                    append_retained(
                        &mut out,
                        &text[bytes.clone()],
                        lines.first.get(),
                        true,
                        cancel,
                    )?;
                }
                Fragment::Source { bytes, .. } => out.push_str(&text[bytes.clone()]),
                Fragment::Label(label)
                | Fragment::Coverage { legacy: label, .. }
                | Fragment::Cut { legacy: label, .. } => {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    out.push_str(label);
                    out.push('\n');
                }
            }
        }
        Ok(Cow::Owned(out))
    }
}

pub(crate) fn append_retained(
    out: &mut String,
    text: &str,
    first: usize,
    annotate: bool,
    cancel: &Cancellation,
) -> io::Result<()> {
    use std::fmt::Write as _;
    if !annotate {
        out.push_str(text);
        return Ok(());
    }
    for (i, raw) in text.split_inclusive('\n').enumerate() {
        if i % 256 == 0 {
            cancel.check()?;
        }
        write!(out, "[L{}] {raw}", first + i).unwrap();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::ContentRevision;

    fn full(text: &str, mode: Detail) -> Representation {
        represent(
            Path::new("lib.rs"),
            "lib.rs",
            text,
            &Coverage::Full,
            mode,
            &Cancellation::default(),
        )
        .unwrap()
    }

    fn render(view: &Representation, text: &str, annotate: bool) -> String {
        view.render(text, annotate, &Cancellation::default())
            .unwrap()
            .into_owned()
    }

    #[test]
    fn outline_maps_multiple_declarations_on_original_crlf_lines() {
        let text = "/// π\r\npub fn a() {1;} fn b() {2;}\r\n";
        let view = full(text, Detail::Outline);
        assert_eq!(view.stats.actual, Detail::Outline);
        let a = text.find("1;").unwrap();
        let b = text.find("2;").unwrap();
        let spans: Vec<_> = view
            .fragments
            .iter()
            .filter_map(|part| match part {
                Fragment::Source { bytes, lines } => Some((bytes.clone(), *lines)),
                _ => None,
            })
            .collect();
        assert_eq!(
            spans,
            [
                (0..a, source_span::range(1, 2)),
                (a + 2..b, source_span::range(2, 2)),
                (b + 2..text.len(), source_span::range(2, 2))
            ]
        );
        let label = "[lib.rs: omitted implementation (original lines 2-2)]\n";
        assert_eq!(
            render(&view, text, true),
            format!(
                "[L1] /// π\r\n[L2] pub fn a() {{\n{label}[L2] }} fn b() {{\n{label}[L2] }}\r\n"
            )
        );
        assert_eq!(
            render(&view, text, false),
            format!("/// π\r\npub fn a() {{\n{label}}} fn b() {{\n{label}}}\r\n")
        );
        assert_eq!(
            view.stats.after,
            SourceSize {
                bytes: text.len() - 4,
                lines: 2
            }
        );
    }

    #[test]
    fn compact_preserves_rust_significant_text_and_intersects_excerpt_coverage() {
        let text = "/// π\r\nconst S: &str = r#\"a\r\n\r\n b\"#;\r\n\r\n \r\nmacro_rules! x { () => { \"keep  \" } }\r\n";
        let coverage = Coverage::Excerpts {
            revision: ContentRevision([0; 32]),
            lines: vec![source_span::range(3, 5)],
        };
        let view = full(text, Detail::Compact);
        assert_eq!(view.stats.actual, Detail::Compact);
        assert_eq!(view.stats.after.bytes, text.len() - 5);
        let output = render(&view, text, false);
        assert!(output.contains("r#\"a\r\n\r\n b\"#;"));
        assert!(output.contains("macro_rules! x { () => { \"keep  \" } }"));
        let part = represent(
            Path::new("lib.rs"),
            "lib.rs",
            text,
            &coverage,
            Detail::Compact,
            &Cancellation::default(),
        )
        .unwrap();
        assert_eq!(render(&part, text, true), "[lib.rs: omitted lines 1-2]\n[lib.rs: original lines 3-5]\n[L3] \r\n[L4]  b\"#;\r\n[lib.rs: omitted blank lines between Rust items (original lines 5-5)]\n[lib.rs: omitted lines 6-7]\n");
        assert_eq!(part.stats.before.lines, 3);
        assert_eq!(part.stats.after.lines, 2);
    }

    #[test]
    fn declared_public_visibility_and_macro_handling_are_conservative() {
        let text = "mod hidden { pub fn unreachable() {} }\npub(crate) fn restricted() {}\npub mod api { /// docs\npub fn visible() { 1; } fn private() {} }\npub trait T { fn defaulted() { 2; } }\npub struct S { pub field: u8, secret: u8 }\nimpl S { pub fn new() {} fn hidden_member() {} }";
        let view = full(text, Detail::PublicInterface);
        assert_eq!(view.stats.actual, Detail::PublicInterface);
        let output = render(&view, text, false);
        for gone in [
            "unreachable",
            "fn restricted()",
            "private()",
            "secret",
            "hidden_member",
            "1;",
            "2;",
        ] {
            assert!(!output.contains(gone), "{gone}: {output}");
        }
        for kept in [
            "pub mod api { /// docs",
            "pub fn visible()",
            "fn defaulted()",
            "pub field: u8",
            "pub fn new()",
            "No target-type reachability",
        ] {
            assert!(output.contains(kept), "{kept}: {output}");
        }
        assert!(output.contains("omitted restricted visibility (original lines 2-2)"));
        let macros = "macro_rules! x { () => { \"protected\" } }";
        assert_eq!(
            render(&full(macros, Detail::Outline), macros, false),
            macros
        );
        assert_eq!(
            full(macros, Detail::PublicInterface).stats.actual,
            Detail::Full
        );
        for source in [
            "fn a() { call!(); }",
            "fn a() { let x = r#\"literal\"#; }",
            "fn a() { /* keep */ }",
            "fn broken( {",
        ] {
            let view = full(source, Detail::Outline);
            assert_eq!(view.stats.actual, Detail::Full);
            assert!(render(&view, source, false).ends_with(source));
        }
    }

    #[test]
    fn fallback_and_path_only_keep_selected_coverage() {
        let text = "fn broken(\r\nπ\r\nprivate";
        let coverage = Coverage::Excerpts {
            revision: ContentRevision([0; 32]),
            lines: vec![source_span::range(2, 2)],
        };
        let cancel = Cancellation::default();
        let make = |mode| {
            represent(
                Path::new("lib.rs"),
                "lib.rs",
                text,
                &coverage,
                mode,
                &cancel,
            )
        };
        let fallback = make(Detail::Compact).unwrap();
        assert_eq!(fallback.stats.actual, Detail::Full);
        assert!(fallback.stats.fallback.unwrap().contains("parse failed"));
        assert_eq!(fallback.stats.after, SourceSize { bytes: 4, lines: 1 });
        let rendered = render(&fallback, text, false);
        assert!(rendered.contains("[lib.rs: original lines 2-2]\nπ\r\n"));
        assert!(!rendered.contains("private"));
        let path = make(Detail::PathOnly).unwrap();
        assert_eq!(path.stats.before, fallback.stats.before);
        assert_eq!(path.stats.after, SourceSize::default());
        let rendered = render(&path, text, true);
        assert!(rendered.contains("contents not included"));
        assert!(rendered.contains("original lines 2-2"));
        assert!(!rendered.contains("[L") && !rendered.contains('π'));
        assert!(make(Detail::Outline).is_err());
        assert!(make(Detail::PublicInterface).is_err());
    }

    #[test]
    fn public_interface_retains_external_trait_relationship_with_original_spans() {
        let text = "pub struct Exported;\r\nimpl external::Trait for Exported {\r\n    fn compute(&self) -> u8 { 7 }\r\n}\r\n";
        let view = full(text, Detail::PublicInterface);
        assert_eq!(view.stats.actual, Detail::PublicInterface);
        let start = text.find('{').unwrap() + 1;
        let end = text.rfind('}').unwrap();
        assert_eq!(
            &view.fragments[1..],
            &[
                Fragment::Source {
                    bytes: 0..start,
                    lines: source_span::range(1, 2)
                },
                Fragment::Cut {
                    bytes: start..end,
                    lines: source_span::range(2, 3),
                    reason: "trait implementation body",
                    legacy: "[lib.rs: omitted trait implementation body (original lines 2-3)]"
                        .into(),
                },
                Fragment::Source {
                    bytes: end..text.len(),
                    lines: source_span::range(4, 4)
                },
            ]
        );
        assert_eq!(render(&view, text, true), format!(
            "[lib.rs: {PUBLIC_NOTE}]\n[L1] pub struct Exported;\r\n[L2] impl external::Trait for Exported {{\n[lib.rs: omitted trait implementation body (original lines 2-3)]\n[L4] }}\r\n"
        ));
    }

    #[test]
    fn possible_attribute_macro_input_falls_back_to_exact_source() {
        for (source, mode) in [
            ("#[generate_api(π)]\r\nstruct Private;\r\npub struct Exported;", Detail::PublicInterface),
            ("#[generate_api(π)]\r\npub fn exported() { 7; }\r\n", Detail::Outline),
            ("#![cfg_attr(feature = \"derive\", generate_api)]\npub struct A;\n\npub struct B;\n", Detail::Compact),
        ] {
            let view = full(source, mode);
            assert_eq!(view.stats.actual, Detail::Full);
            let reason = view.stats.fallback.unwrap();
            assert!(reason.contains("attribute macro input"));
            assert_eq!(view.stats.before, view.stats.after);
            assert_eq!(render(&view, source, false).as_bytes(), format!(
                "[lib.rs: requested {}; using Full source: {reason}]\n{source}", mode.label()
            ).as_bytes());
        }
    }
}
