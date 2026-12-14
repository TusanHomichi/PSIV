//! `#[cfg(...)]` evaluation, `#[path]` attribute extraction, static embed
//! argument evaluation, and AST attribute accessors for the production-embed
//! audit.

use std::path::Path;

use proc_macro2::{TokenStream, TokenTree};
use syn::parse::{Parse, ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::{
    Attribute, Expr, ExprLit, ExprMacro, ForeignItem, ImplItem, Item, Lit, Macro, Meta, Token,
    TraitItem,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CfgEval {
    True,
    False,
    Unknown,
}

impl CfgEval {
    fn not(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Unknown => Self::Unknown,
        }
    }

    fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::False, _) | (_, Self::False) => Self::False,
            (Self::True, Self::True) => Self::True,
            _ => Self::Unknown,
        }
    }

    fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::True, _) | (_, Self::True) => Self::True,
            (Self::False, Self::False) => Self::False,
            _ => Self::Unknown,
        }
    }
}

pub(super) fn unraw_ident(ident: &proc_macro2::Ident) -> String {
    let text = ident.to_string();
    if let Some(stripped) = text.strip_prefix("r#") {
        stripped.to_owned()
    } else {
        text
    }
}

pub(super) fn path_is_ident(path: &syn::Path, name: &str) -> bool {
    path.leading_colon.is_none()
        && path.segments.len() == 1
        && unraw_ident(&path.segments[0].ident) == name
}

pub(super) fn is_std_or_bare(path: &syn::Path, name: &str) -> bool {
    match path.segments.len() {
        1 => path.leading_colon.is_none() && unraw_ident(&path.segments[0].ident) == name,
        2 => {
            let first = unraw_ident(&path.segments[0].ident);
            matches!(first.as_str(), "core" | "std") && unraw_ident(&path.segments[1].ident) == name
        }
        _ => false,
    }
}

pub(super) fn embed_name_str(name: &str) -> Option<&'static str> {
    match name {
        "include_str" => Some("include_str"),
        "include_bytes" => Some("include_bytes"),
        "include" => Some("include"),
        _ => None,
    }
}

pub(super) fn embed_macro_name(path: &syn::Path) -> Option<&'static str> {
    let last = unraw_ident(&path.segments.last()?.ident);
    embed_name_str(&last)
}

fn parse_cfg_pred(input: ParseStream<'_>) -> syn::Result<CfgEval> {
    if input.peek(syn::LitBool) {
        let lit: syn::LitBool = input.parse()?;
        return Ok(if lit.value {
            CfgEval::True
        } else {
            CfgEval::False
        });
    }
    let path = input.call(syn::Path::parse_mod_style)?;
    if input.peek(syn::token::Paren) {
        let content;
        syn::parenthesized!(content in input);
        let preds = content.parse_terminated(parse_cfg_pred, Token![,])?;
        if path_is_ident(&path, "not") {
            return Ok(if preds.len() == 1 {
                preds[0].not()
            } else {
                CfgEval::Unknown
            });
        }
        if path_is_ident(&path, "all") {
            return Ok(preds.into_iter().fold(CfgEval::True, CfgEval::and));
        }
        if path_is_ident(&path, "any") {
            return Ok(preds.into_iter().fold(CfgEval::False, CfgEval::or));
        }
        return Ok(CfgEval::Unknown);
    }
    if input.peek(Token![=]) {
        let _eq: Token![=] = input.parse()?;
        let _expr: Expr = input.parse()?;
        return Ok(CfgEval::Unknown);
    }
    if path_is_ident(&path, "test") {
        Ok(CfgEval::False)
    } else {
        Ok(CfgEval::Unknown)
    }
}

fn eval_cfg_stream(tokens: TokenStream) -> CfgEval {
    Parser::parse2(parse_cfg_pred, tokens).unwrap_or(CfgEval::Unknown)
}

pub(super) fn parse_cfg_attr(tokens: TokenStream) -> Option<(CfgEval, Vec<Meta>)> {
    Parser::parse2(
        |input: ParseStream<'_>| {
            let pred = parse_cfg_pred(input)?;
            if pred == CfgEval::False {
                let _rest: TokenStream = input.parse()?;
                return Ok((CfgEval::False, Vec::new()));
            }
            let mut metas = Vec::new();
            while input.peek(Token![,]) {
                let _comma: Token![,] = input.parse()?;
                if input.is_empty() {
                    break;
                }
                metas.push(input.parse::<Meta>()?);
            }
            Ok((pred, metas))
        },
        tokens,
    )
    .ok()
}

fn meta_disables_production(meta: &Meta) -> bool {
    let Meta::List(list) = meta else {
        return false;
    };
    if path_is_ident(&list.path, "cfg") {
        return eval_cfg_stream(list.tokens.clone()) == CfgEval::False;
    }
    if path_is_ident(&list.path, "cfg_attr")
        && let Some((CfgEval::True, nested)) = parse_cfg_attr(list.tokens.clone())
    {
        return nested.iter().any(meta_disables_production);
    }
    false
}

pub(super) fn is_test_only(attrs: &[Attribute]) -> bool {
    attrs
        .iter()
        .any(|attr| meta_disables_production(&attr.meta))
}

fn literal_str_expr(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Str(lit), ..
        }) => Some(lit.value()),
        Expr::Group(group) => literal_str_expr(&group.expr),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct PathAttrs {
    pub(super) unconditional: Vec<String>,
    pub(super) conditional: Vec<String>,
    pub(super) dynamic: bool,
}

fn collect_path_meta(meta: &Meta, conditional: bool, out: &mut PathAttrs) {
    if path_is_ident(meta.path(), "path") {
        match meta {
            Meta::NameValue(nv) => {
                if let Some(lit) = literal_str_expr(&nv.value) {
                    if conditional {
                        out.conditional.push(lit);
                    } else {
                        out.unconditional.push(lit);
                    }
                } else {
                    out.dynamic = true;
                }
            }
            Meta::Path(_) | Meta::List(_) => {
                out.dynamic = true;
            }
        }
        return;
    }
    if let Meta::List(list) = meta
        && path_is_ident(&list.path, "cfg_attr")
        && let Some((pred, nested)) = parse_cfg_attr(list.tokens.clone())
    {
        match pred {
            CfgEval::False => {}
            CfgEval::True => {
                for inner in &nested {
                    collect_path_meta(inner, conditional, out);
                }
            }
            CfgEval::Unknown => {
                for inner in &nested {
                    collect_path_meta(inner, true, out);
                }
            }
        }
    }
}

pub(super) fn extract_path_attrs(attrs: &[Attribute]) -> PathAttrs {
    let mut out = PathAttrs::default();
    for attr in attrs {
        collect_path_meta(&attr.meta, false, &mut out);
    }
    out
}

struct EmbedArg {
    expr: Expr,
}

impl Parse for EmbedArg {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let expr: Expr = input.parse()?;
        let _trailing: Option<Token![,]> = input.parse()?;
        Ok(Self { expr })
    }
}

pub(super) fn eval_embed_tokens(tokens: TokenStream, crate_dir: &Path) -> Option<String> {
    let arg: EmbedArg = syn::parse2(tokens).ok()?;
    eval_string_expr(&arg.expr, crate_dir)
}

fn eval_string_expr(expr: &Expr, crate_dir: &Path) -> Option<String> {
    match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Str(lit), ..
        }) => Some(lit.value()),
        Expr::Group(group) => eval_string_expr(&group.expr, crate_dir),
        Expr::Macro(ExprMacro { mac, .. }) => eval_string_macro(mac, crate_dir),
        _ => None,
    }
}

fn eval_string_macro(mac: &Macro, crate_dir: &Path) -> Option<String> {
    if is_std_or_bare(&mac.path, "concat") {
        let args = Parser::parse2(
            Punctuated::<Expr, Token![,]>::parse_terminated,
            mac.tokens.clone(),
        )
        .ok()?;
        let mut out = String::new();
        for arg in &args {
            out.push_str(&eval_concat_arg(arg, crate_dir)?);
        }
        return Some(out);
    }
    if is_std_or_bare(&mac.path, "env") {
        let args = Parser::parse2(
            Punctuated::<Expr, Token![,]>::parse_terminated,
            mac.tokens.clone(),
        )
        .ok()?;
        if !matches!(args.len(), 1 | 2) {
            return None;
        }
        if eval_string_expr(&args[0], crate_dir).as_deref() == Some("CARGO_MANIFEST_DIR") {
            return crate_dir.to_str().map(str::to_owned);
        }
    }
    None
}

fn eval_concat_arg(expr: &Expr, crate_dir: &Path) -> Option<String> {
    match expr {
        Expr::Lit(ExprLit { lit, .. }) => match lit {
            Lit::Str(s) => Some(s.value()),
            Lit::Char(c) => Some(c.value().to_string()),
            Lit::Bool(b) => Some(b.value().to_string()),
            Lit::Int(i) => Some(i.base10_digits().to_owned()),
            _ => None,
        },
        Expr::Group(group) => eval_concat_arg(&group.expr, crate_dir),
        Expr::Macro(ExprMacro { mac, .. }) => eval_string_macro(mac, crate_dir),
        _ => None,
    }
}

pub(super) fn preview_tokens(tokens: &TokenStream) -> String {
    let compact: String = tokens
        .to_string()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if compact.chars().count() > 80 {
        let prefix: String = compact.chars().take(77).collect();
        format!("{prefix}...")
    } else {
        compact
    }
}

pub(super) fn item_attrs(item: &Item) -> Option<&[Attribute]> {
    match item {
        Item::Const(i) => Some(&i.attrs),
        Item::Enum(i) => Some(&i.attrs),
        Item::ExternCrate(i) => Some(&i.attrs),
        Item::Fn(i) => Some(&i.attrs),
        Item::ForeignMod(i) => Some(&i.attrs),
        Item::Impl(i) => Some(&i.attrs),
        Item::Macro(i) => Some(&i.attrs),
        Item::Mod(i) => Some(&i.attrs),
        Item::Static(i) => Some(&i.attrs),
        Item::Struct(i) => Some(&i.attrs),
        Item::Trait(i) => Some(&i.attrs),
        Item::TraitAlias(i) => Some(&i.attrs),
        Item::Type(i) => Some(&i.attrs),
        Item::Union(i) => Some(&i.attrs),
        Item::Use(i) => Some(&i.attrs),
        _ => None,
    }
}

pub(super) fn impl_item_attrs(item: &ImplItem) -> Option<&[Attribute]> {
    match item {
        ImplItem::Const(i) => Some(&i.attrs),
        ImplItem::Fn(i) => Some(&i.attrs),
        ImplItem::Type(i) => Some(&i.attrs),
        ImplItem::Macro(i) => Some(&i.attrs),
        _ => None,
    }
}

pub(super) fn trait_item_attrs(item: &TraitItem) -> Option<&[Attribute]> {
    match item {
        TraitItem::Const(i) => Some(&i.attrs),
        TraitItem::Fn(i) => Some(&i.attrs),
        TraitItem::Type(i) => Some(&i.attrs),
        TraitItem::Macro(i) => Some(&i.attrs),
        _ => None,
    }
}

pub(super) fn foreign_item_attrs(item: &ForeignItem) -> Option<&[Attribute]> {
    match item {
        ForeignItem::Fn(i) => Some(&i.attrs),
        ForeignItem::Static(i) => Some(&i.attrs),
        ForeignItem::Type(i) => Some(&i.attrs),
        ForeignItem::Macro(i) => Some(&i.attrs),
        _ => None,
    }
}

pub(super) fn expr_attrs(expr: &Expr) -> Option<&[Attribute]> {
    match expr {
        Expr::Array(e) => Some(&e.attrs),
        Expr::Assign(e) => Some(&e.attrs),
        Expr::Async(e) => Some(&e.attrs),
        Expr::Await(e) => Some(&e.attrs),
        Expr::Binary(e) => Some(&e.attrs),
        Expr::Block(e) => Some(&e.attrs),
        Expr::Break(e) => Some(&e.attrs),
        Expr::Call(e) => Some(&e.attrs),
        Expr::Cast(e) => Some(&e.attrs),
        Expr::Closure(e) => Some(&e.attrs),
        Expr::Const(e) => Some(&e.attrs),
        Expr::Continue(e) => Some(&e.attrs),
        Expr::Field(e) => Some(&e.attrs),
        Expr::ForLoop(e) => Some(&e.attrs),
        Expr::Group(e) => Some(&e.attrs),
        Expr::If(e) => Some(&e.attrs),
        Expr::Index(e) => Some(&e.attrs),
        Expr::Infer(e) => Some(&e.attrs),
        Expr::Let(e) => Some(&e.attrs),
        Expr::Lit(e) => Some(&e.attrs),
        Expr::Loop(e) => Some(&e.attrs),
        Expr::Macro(e) => Some(&e.attrs),
        Expr::Match(e) => Some(&e.attrs),
        Expr::MethodCall(e) => Some(&e.attrs),
        Expr::Paren(e) => Some(&e.attrs),
        Expr::Path(e) => Some(&e.attrs),
        Expr::Range(e) => Some(&e.attrs),
        Expr::RawAddr(e) => Some(&e.attrs),
        Expr::Reference(e) => Some(&e.attrs),
        Expr::Repeat(e) => Some(&e.attrs),
        Expr::Return(e) => Some(&e.attrs),
        Expr::Struct(e) => Some(&e.attrs),
        Expr::Try(e) => Some(&e.attrs),
        Expr::TryBlock(e) => Some(&e.attrs),
        Expr::Tuple(e) => Some(&e.attrs),
        Expr::Unary(e) => Some(&e.attrs),
        Expr::Unsafe(e) => Some(&e.attrs),
        Expr::While(e) => Some(&e.attrs),
        Expr::Yield(e) => Some(&e.attrs),
        _ => None,
    }
}

pub(super) fn is_punct(tree: &TokenTree, ch: char) -> bool {
    matches!(tree, TokenTree::Punct(p) if p.as_char() == ch)
}

fn is_colon2_before(trees: &[TokenTree], index: usize) -> bool {
    index >= 2 && is_punct(&trees[index - 1], ':') && is_punct(&trees[index - 2], ':')
}

pub(super) fn is_std_or_bare_token(trees: &[TokenTree], index: usize) -> bool {
    if !is_colon2_before(trees, index) {
        return true;
    }
    if index >= 3
        && let TokenTree::Ident(prefix) = &trees[index - 3]
        && matches!(unraw_ident(prefix).as_str(), "core" | "std")
    {
        if index == 3 || !is_punct(&trees[index - 4], ':') {
            return true;
        }
        return is_colon2_before(trees, index - 3)
            && (index == 5 || !matches!(trees[index - 6], TokenTree::Ident(_)));
    }
    false
}
