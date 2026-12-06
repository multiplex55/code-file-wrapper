//! Bounded syntactic declarations. Macro bodies are opaque to the AST visitor.
use proc_macro2::Ident;
use std::collections::BTreeMap;
use syn::visit::{self, Visit};

pub(crate) const LIMIT: usize = 256 * 1024;
pub(crate) type Declarations = BTreeMap<usize, &'static str>;

#[derive(Default)]
struct Collect(Declarations);

impl Collect {
    fn add(&mut self, ident: &Ident, kind: &'static str) {
        self.0.insert(
            ident.span().byte_range().start
                + if ident.to_string().starts_with("r#") {
                    2
                } else {
                    0
                },
            kind,
        );
    }
}

macro_rules! classify {
    ($($method:ident, $node:ident, $field:tt, $kind:literal);* $(;)?) => {
        impl<'ast> Visit<'ast> for Collect {
            fn visit_item_macro(&mut self, node: &'ast syn::ItemMacro) {
                if let Some(ident) = &node.ident {
                    self.add(ident, "macro");
                }
                // Do not inspect token bodies as Rust item syntax.
            }
            $(fn $method(&mut self, node: &'ast syn::$node) {
                self.add(&node.$field, $kind);
                visit::$method(self, node);
            })*
        }
    }
}

classify! {
    visit_signature, Signature, ident, "function";
    visit_item_struct, ItemStruct, ident, "struct";
    visit_item_enum, ItemEnum, ident, "enum";
    visit_item_union, ItemUnion, ident, "union";
    visit_item_type, ItemType, ident, "type alias";
    visit_item_trait, ItemTrait, ident, "trait";
    visit_item_trait_alias, ItemTraitAlias, ident, "trait alias";
    visit_item_mod, ItemMod, ident, "module";
    visit_item_const, ItemConst, ident, "constant";
    visit_item_static, ItemStatic, ident, "static";
    visit_variant, Variant, ident, "variant";
    visit_impl_item_type, ImplItemType, ident, "associated type";
    visit_trait_item_type, TraitItemType, ident, "associated type";
    visit_impl_item_const, ImplItemConst, ident, "associated constant";
    visit_trait_item_const, TraitItemConst, ident, "associated constant";
}

pub(crate) fn declarations(text: &str) -> Result<Declarations, &'static str> {
    let (ast, offset) = parse(text)?;
    let mut collected = Collect::default();
    collected.visit_file(&ast);
    Ok(collected
        .0
        .into_iter()
        .map(|(start, kind)| (start + offset, kind))
        .collect())
}

/// Only plain literal documentation is recognized as inert here. Other
/// attributes may be tool/compiler attributes, proc macros, or invoke macros
/// indirectly (`cfg_attr`, `derive`); no resolution is attempted.
pub(crate) fn may_have_attribute_macro_input(ast: &syn::File) -> bool {
    struct Check(bool);
    impl<'ast> Visit<'ast> for Check {
        fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
            let literal_doc = matches!(&attr.meta, syn::Meta::NameValue(meta)
                if meta.path.is_ident("doc")
                    && matches!(&meta.value, syn::Expr::Lit(expr)
                        if matches!(&expr.lit, syn::Lit::Str(_))));
            self.0 |= !literal_doc;
        }
    }
    let mut check = Check(false);
    check.visit_file(ast);
    check.0
}

/// Span byte ranges from this AST are relative to the input minus `offset`.
pub(crate) fn parse(text: &str) -> Result<(syn::File, usize), &'static str> {
    if text.len() > LIMIT {
        return Err("Rust syntax byte limit exceeded; text fallback");
    }
    // Preflight token tree depth iteratively before the recursive parser. Also
    // bound total tokens to limit deeply recursive non-delimited expressions.
    let source = text.strip_prefix('\u{feff}').unwrap_or(text);
    let source = if source
        .strip_prefix("#!")
        .is_some_and(|tail| !tail.trim_start().starts_with('['))
    {
        source.find('\n').map_or("", |index| &source[index..])
    } else {
        source
    };
    let offset = text.len() - source.len();
    let tokens: proc_macro2::TokenStream = source
        .parse()
        .map_err(|_| "Rust parse failed; text fallback")?;
    let mut stack = vec![tokens.clone().into_iter()];
    let mut count = 0;
    while let Some(iter) = stack.last_mut() {
        match iter.next() {
            Some(token) => {
                count += 1;
                if count > 4096 || stack.len() > 32 {
                    return Err("Rust syntax complexity limit exceeded; text fallback");
                }
                if let proc_macro2::TokenTree::Group(group) = token {
                    stack.push(group.stream().into_iter());
                }
            }
            None => {
                stack.pop();
            }
        }
    }
    syn::parse2(tokens)
        .map(|ast| (ast, offset))
        .map_err(|_| "Rust parse failed; text fallback")
}
