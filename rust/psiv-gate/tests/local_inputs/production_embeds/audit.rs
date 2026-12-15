//! Module-graph walker and AST/token-stream embed auditor.

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use serde_json::Value;
use syn::visit::{self, Visit};
use syn::{
    Arm, Expr, Field, FieldValue, ForeignItem, ImplItem, Item, ItemMod, Macro, MetaList, Stmt,
    TraitItem, Variant,
};

use super::cfg::{
    CfgEval, embed_macro_name, embed_name_str, eval_embed_tokens, expr_attrs, extract_path_attrs,
    foreign_item_attrs, impl_item_attrs, is_punct, is_std_or_bare, is_std_or_bare_token,
    is_test_only, item_attrs, parse_cfg_attr, path_is_ident, preview_tokens, trait_item_attrs,
    unraw_ident,
};

struct PendingFile {
    path: PathBuf,
    owns_dir: bool,
    allow_expr_fragment: bool,
}

struct Audit<'a> {
    root: &'a Path,
    root_canon: PathBuf,
    keyed: &'a [&'a str],
    findings: BTreeSet<String>,
    inputs: BTreeSet<String>,
}

impl<'a> Audit<'a> {
    fn new(root: &'a Path, keyed: &'a [&'a str]) -> Self {
        Self {
            root,
            root_canon: fs::canonicalize(root).unwrap(),
            keyed,
            findings: BTreeSet::new(),
            inputs: BTreeSet::new(),
        }
    }

    fn rel_display(&self, path: &Path) -> String {
        let rel = path
            .strip_prefix(&self.root_canon)
            .or_else(|_| path.strip_prefix(self.root))
            .unwrap_or(path);
        rel.to_string_lossy().replace('\\', "/")
    }

    fn is_keyed(&self, resolved: &Path) -> bool {
        let Ok(relative) = resolved.strip_prefix(&self.root_canon) else {
            return false;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        self.keyed.iter().any(|&k| {
            relative == k
                || relative
                    .strip_prefix(k)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    }

    fn check_embed(
        &mut self,
        file: &Path,
        crate_canon: &Path,
        macro_name: &str,
        tokens: TokenStream,
        queue: &mut VecDeque<PendingFile>,
    ) {
        let rel_file = self.rel_display(file);
        let Some(target) = eval_embed_tokens(tokens.clone(), crate_canon) else {
            let preview = preview_tokens(&tokens);
            self.findings
                .insert(format!("{rel_file}: dynamic {macro_name}!({preview})"));
            return;
        };
        let file_dir = file.parent().unwrap_or(self.root);
        let candidate = file_dir.join(&target);
        match fs::canonicalize(&candidate) {
            Err(_) => {
                self.findings
                    .insert(format!("{rel_file}: {target} (unresolved)"));
            }
            Ok(resolved) => {
                self.inputs.insert(self.rel_display(&resolved));
                if !self.is_keyed(&resolved) {
                    self.findings.insert(format!("{rel_file}: {target}"));
                }
                if macro_name == "include" && resolved.is_file() {
                    queue.push_back(PendingFile {
                        path: resolved,
                        owns_dir: true,
                        allow_expr_fragment: true,
                    });
                }
            }
        }
    }

    fn scan_crate(&mut self, crate_dir: &Path, roots: Vec<PathBuf>) {
        let crate_canon = fs::canonicalize(crate_dir).unwrap_or_else(|_| crate_dir.to_path_buf());
        let mut queue: VecDeque<PendingFile> = roots
            .into_iter()
            .map(|path| PendingFile {
                path,
                owns_dir: true,
                allow_expr_fragment: false,
            })
            .collect();
        let mut seen = BTreeSet::new();

        while let Some(pending) = queue.pop_front() {
            let Ok(canon) = fs::canonicalize(&pending.path) else {
                self.findings.insert(format!(
                    "{}: unreadable module",
                    self.rel_display(&pending.path)
                ));
                continue;
            };
            if !seen.insert((canon.clone(), pending.owns_dir)) {
                continue;
            }
            let Ok(source) = fs::read_to_string(&canon) else {
                self.findings
                    .insert(format!("{}: unreadable source", self.rel_display(&canon)));
                continue;
            };
            let file_dir = canon.parent().unwrap_or(self.root);
            let current_dir = if pending.owns_dir {
                file_dir.to_path_buf()
            } else {
                canon.with_extension("")
            };
            match syn::parse_file(&source) {
                Ok(ast) => {
                    if is_test_only(&ast.attrs) {
                        continue;
                    }
                    self.inputs.insert(self.rel_display(&canon));
                    let mut scanner = FileScanner {
                        audit: self,
                        crate_canon: &crate_canon,
                        file: &canon,
                        file_dir,
                        current_dir,
                        inline_depth: 0,
                        queue: &mut queue,
                    };
                    scanner.visit_file(&ast);
                }
                Err(err) if pending.allow_expr_fragment => {
                    let mut scanner = FileScanner {
                        audit: self,
                        crate_canon: &crate_canon,
                        file: &canon,
                        file_dir,
                        current_dir,
                        inline_depth: 0,
                        queue: &mut queue,
                    };
                    if let Ok(expr) = syn::parse_str::<Expr>(&source) {
                        scanner.visit_expr(&expr);
                    } else if let Ok(ts) = source.parse::<TokenStream>() {
                        scanner.scan_token_stream(ts);
                    } else {
                        scanner.audit.findings.insert(format!(
                            "{}: unparseable source ({err})",
                            scanner.audit.rel_display(&canon)
                        ));
                    }
                }
                Err(err) => {
                    self.findings.insert(format!(
                        "{}: unparseable source ({err})",
                        self.rel_display(&canon)
                    ));
                }
            }
        }
    }
}

struct FileScanner<'a, 'b> {
    audit: &'b mut Audit<'a>,
    crate_canon: &'b Path,
    file: &'b Path,
    file_dir: &'b Path,
    current_dir: PathBuf,
    inline_depth: usize,
    queue: &'b mut VecDeque<PendingFile>,
}

impl FileScanner<'_, '_> {
    fn enqueue_module(
        &mut self,
        target: PathBuf,
        owns_dir: bool,
        mod_name: &str,
        explicit: Option<&str>,
    ) -> bool {
        if !target.is_file() {
            return false;
        }
        if let Ok(resolved) = fs::canonicalize(&target)
            && !self.audit.is_keyed(&resolved)
        {
            let rel_file = self.audit.rel_display(self.file);
            if let Some(path) = explicit {
                self.audit
                    .findings
                    .insert(format!("{rel_file}: unkeyed module {mod_name} ({path})"));
            } else {
                let target_rel = self.audit.rel_display(&resolved);
                self.audit.findings.insert(format!(
                    "{rel_file}: unkeyed module {mod_name} ({target_rel})"
                ));
            }
        }
        self.queue.push_back(PendingFile {
            path: target,
            owns_dir,
            allow_expr_fragment: false,
        });
        true
    }

    fn scan_token_stream(&mut self, stream: TokenStream) {
        let trees: Vec<TokenTree> = stream.into_iter().collect();
        let mut i = 0;
        while i < trees.len() {
            if let TokenTree::Ident(ident) = &trees[i]
                && (i == 0 || !is_punct(&trees[i - 1], '$'))
                && trees.get(i + 1).is_some_and(|t| is_punct(t, '!'))
                && let Some(TokenTree::Group(group)) = trees.get(i + 2)
                && group.delimiter() != Delimiter::None
            {
                let name = unraw_ident(ident);
                if name == "stringify" && is_std_or_bare_token(&trees, i) {
                    i += 3;
                    continue;
                }
                if let Some(embed_name) = embed_name_str(&name) {
                    self.audit.check_embed(
                        self.file,
                        self.crate_canon,
                        embed_name,
                        group.stream(),
                        self.queue,
                    );
                    i += 3;
                    continue;
                }
            }
            if let TokenTree::Group(group) = &trees[i] {
                self.scan_token_stream(group.stream());
            }
            i += 1;
        }
    }
}

impl<'ast> Visit<'ast> for FileScanner<'_, '_> {
    fn visit_item(&mut self, item: &'ast Item) {
        if item_attrs(item).is_some_and(is_test_only) {
            return;
        }
        visit::visit_item(self, item);
    }

    fn visit_item_mod(&mut self, item_mod: &'ast ItemMod) {
        if is_test_only(&item_mod.attrs) {
            return;
        }
        for attr in &item_mod.attrs {
            self.visit_attribute(attr);
        }
        let mod_name = unraw_ident(&item_mod.ident);
        let paths = extract_path_attrs(&item_mod.attrs);
        let attr_base = if self.inline_depth == 0 {
            self.file_dir.to_path_buf()
        } else {
            self.current_dir.clone()
        };
        if paths.dynamic {
            self.audit.findings.insert(format!(
                "{}: dynamic #[path] on mod {mod_name}",
                self.audit.rel_display(self.file)
            ));
        }
        match &item_mod.content {
            Some((_, items)) => {
                let next_dirs: Vec<PathBuf> = if !paths.unconditional.is_empty() {
                    paths
                        .unconditional
                        .iter()
                        .chain(&paths.conditional)
                        .map(|p| attr_base.join(p))
                        .collect()
                } else if !paths.conditional.is_empty() {
                    paths
                        .conditional
                        .iter()
                        .map(|p| attr_base.join(p))
                        .chain(std::iter::once(self.current_dir.join(&mod_name)))
                        .collect()
                } else {
                    vec![self.current_dir.join(&mod_name)]
                };
                for next_dir in next_dirs {
                    let prev_dir = std::mem::replace(&mut self.current_dir, next_dir);
                    self.inline_depth += 1;
                    for item in items {
                        self.visit_item(item);
                    }
                    self.inline_depth -= 1;
                    self.current_dir = prev_dir;
                }
            }
            None => {
                if !paths.unconditional.is_empty() || !paths.conditional.is_empty() {
                    for p in paths.unconditional.iter().chain(&paths.conditional) {
                        if !self.enqueue_module(attr_base.join(p), true, &mod_name, Some(p)) {
                            self.audit.findings.insert(format!(
                                "{}: unresolved module {mod_name} ({p})",
                                self.audit.rel_display(self.file)
                            ));
                        }
                    }
                    if paths.unconditional.is_empty() {
                        let file_cand = self.current_dir.join(format!("{mod_name}.rs"));
                        let dir_cand = self.current_dir.join(&mod_name).join("mod.rs");
                        self.enqueue_module(file_cand, false, &mod_name, None);
                        self.enqueue_module(dir_cand, true, &mod_name, None);
                    }
                } else if !paths.dynamic {
                    let file_cand = self.current_dir.join(format!("{mod_name}.rs"));
                    let dir_cand = self.current_dir.join(&mod_name).join("mod.rs");
                    let found = self.enqueue_module(file_cand, false, &mod_name, None)
                        || self.enqueue_module(dir_cand, true, &mod_name, None);
                    if !found {
                        self.audit.findings.insert(format!(
                            "{}: unresolved module {mod_name}",
                            self.audit.rel_display(self.file)
                        ));
                    }
                }
            }
        }
    }

    fn visit_impl_item(&mut self, item: &'ast ImplItem) {
        if impl_item_attrs(item).is_some_and(is_test_only) {
            return;
        }
        visit::visit_impl_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &'ast TraitItem) {
        if trait_item_attrs(item).is_some_and(is_test_only) {
            return;
        }
        visit::visit_trait_item(self, item);
    }

    fn visit_foreign_item(&mut self, item: &'ast ForeignItem) {
        if foreign_item_attrs(item).is_some_and(is_test_only) {
            return;
        }
        visit::visit_foreign_item(self, item);
    }

    fn visit_stmt(&mut self, stmt: &'ast Stmt) {
        match stmt {
            Stmt::Local(local) if is_test_only(&local.attrs) => return,
            Stmt::Macro(mac) if is_test_only(&mac.attrs) => return,
            _ => {}
        }
        visit::visit_stmt(self, stmt);
    }

    fn visit_arm(&mut self, arm: &'ast Arm) {
        if is_test_only(&arm.attrs) {
            return;
        }
        visit::visit_arm(self, arm);
    }

    fn visit_field(&mut self, field: &'ast Field) {
        if is_test_only(&field.attrs) {
            return;
        }
        visit::visit_field(self, field);
    }

    fn visit_field_value(&mut self, field: &'ast FieldValue) {
        if is_test_only(&field.attrs) {
            return;
        }
        visit::visit_field_value(self, field);
    }

    fn visit_variant(&mut self, variant: &'ast Variant) {
        if is_test_only(&variant.attrs) {
            return;
        }
        visit::visit_variant(self, variant);
    }

    fn visit_expr(&mut self, expr: &'ast Expr) {
        if expr_attrs(expr).is_some_and(is_test_only) {
            return;
        }
        visit::visit_expr(self, expr);
    }

    fn visit_meta_list(&mut self, list: &'ast MetaList) {
        if path_is_ident(&list.path, "cfg") {
            return;
        }
        if path_is_ident(&list.path, "cfg_attr") {
            if let Some((pred, nested)) = parse_cfg_attr(list.tokens.clone()) {
                if pred != CfgEval::False {
                    for meta in &nested {
                        visit::visit_meta(self, meta);
                    }
                }
            } else {
                self.scan_token_stream(list.tokens.clone());
            }
            return;
        }
        visit::visit_meta_list(self, list);
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        if let Some(name) = embed_macro_name(&mac.path) {
            self.audit.check_embed(
                self.file,
                self.crate_canon,
                name,
                mac.tokens.clone(),
                self.queue,
            );
            return;
        }
        if is_std_or_bare(&mac.path, "stringify") {
            return;
        }
        visit::visit_macro(self, mac);
    }

    fn visit_token_stream(&mut self, tokens: &'ast TokenStream) {
        self.scan_token_stream(tokens.clone());
    }
}

fn default_production_roots(crate_dir: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for candidate in [
        crate_dir.join("src/lib.rs"),
        crate_dir.join("src/main.rs"),
        crate_dir.join("build.rs"),
    ] {
        if candidate.is_file() {
            roots.push(candidate);
        }
    }
    if let Ok(entries) = fs::read_dir(crate_dir.join("src/bin")) {
        let mut bins: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        bins.sort();
        for path in bins {
            if path.extension().is_some_and(|ext| ext == "rs") && path.is_file() {
                roots.push(path);
            } else if path.is_dir() {
                let main = path.join("main.rs");
                if main.is_file() {
                    roots.push(main);
                }
            }
        }
    }
    roots
}

pub(super) fn find_unkeyed_embeds(root: &Path, crates: &[String], keyed: &[&str]) -> Vec<String> {
    let mut audit = Audit::new(root, keyed);
    for crate_rel in crates {
        let crate_dir = root.join(crate_rel);
        let roots = default_production_roots(&crate_dir);
        audit.scan_crate(&crate_dir, roots);
    }
    audit.findings.into_iter().collect()
}

pub(super) fn find_unkeyed_embeds_from_targets(
    root: &Path,
    crate_targets: &[(PathBuf, Vec<PathBuf>)],
    keyed: &[&str],
) -> Vec<String> {
    production_inputs(root, crate_targets, keyed).1
}

/// Return the files reached from production targets and all audit findings.
/// A library dependency contributes no standalone binary or test targets.
pub(super) fn production_inputs(
    root: &Path,
    crate_targets: &[(PathBuf, Vec<PathBuf>)],
    keyed: &[&str],
) -> (BTreeSet<String>, Vec<String>) {
    let mut audit = Audit::new(root, keyed);
    for (crate_dir, roots) in crate_targets {
        audit
            .inputs
            .insert(audit.rel_display(&crate_dir.join("Cargo.toml")));
        audit.scan_crate(crate_dir, roots.clone());
    }
    (audit.inputs, audit.findings.into_iter().collect())
}

pub(super) fn production_targets_for(pkg: &Value, include_bins: bool) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for target in pkg["targets"].as_array().unwrap() {
        let is_prod = target["kind"].as_array().unwrap().iter().any(|kind| {
            let Some(kind) = kind.as_str() else {
                return false;
            };
            matches!(
                kind,
                "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro" | "custom-build"
            ) || (include_bins && kind == "bin")
        });
        if is_prod {
            roots.push(PathBuf::from(target["src_path"].as_str().unwrap()));
        }
    }
    roots
}
