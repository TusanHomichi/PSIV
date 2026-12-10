//! Source-level float guard. Rust tokens and CommonMark blocks have one owner.
//! No type inference, macro expansion, or generated/included documentation.

mod docs;
pub use docs::{Example, examples};
use ra_ap_rustc_lexer::{DocStyle, FrontmatterAllowed, LiteralKind, TokenKind};
use serde::Serialize;
use serde_json::{Value, json};
use std::{fs, path::Path};

pub const CRATES: [&str; 4] = ["psiv-core", "psiv-data", "psiv-runtime", "kit-pack"];
pub type Site = (usize, String);

#[derive(Clone, Copy)]
struct Token<'a> {
    kind: TokenKind,
    text: &'a str,
    line: usize,
}
fn tokens(source: &str) -> Vec<Token<'_>> {
    let mut offset = 0;
    let mut line = 1;
    ra_ap_rustc_lexer::tokenize(source, FrontmatterAllowed::No)
        .map(|token| {
            let end = offset + token.len as usize;
            let text = &source[offset..end];
            let result = Token {
                kind: token.kind,
                text,
                line,
            };
            offset = end;
            line += text.bytes().filter(|&b| b == b'\n').count();
            result
        })
        .collect()
}
fn trivia(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
    )
}
fn ident<'a>(token: &Token<'a>) -> &'a str {
    token.text.strip_prefix("r#").unwrap_or(token.text)
}

fn receiver_ident(token: &Token<'_>) -> bool {
    if token.kind == TokenKind::RawIdent || token.text == "self" {
        return true;
    }
    token.kind == TokenKind::Ident
        && !matches!(
            token.text,
            "as" | "break"
                | "const"
                | "continue"
                | "crate"
                | "else"
                | "enum"
                | "extern"
                | "false"
                | "fn"
                | "for"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "ref"
                | "return"
                | "Self"
                | "static"
                | "struct"
                | "super"
                | "trait"
                | "true"
                | "type"
                | "unsafe"
                | "use"
                | "where"
                | "while"
                | "async"
                | "await"
                | "dyn"
                | "abstract"
                | "become"
                | "box"
                | "do"
                | "final"
                | "macro"
                | "override"
                | "priv"
                | "typeof"
                | "unsized"
                | "virtual"
                | "yield"
                | "try"
                | "gen"
        )
}

pub fn float_sites(source: &str) -> Vec<Site> {
    sites_in(&tokens(source))
}

/// [`float_sites`] over an already-lexed source.
fn sites_in(stream: &[Token<'_>]) -> Vec<Site> {
    let tokens: Vec<_> = stream.iter().filter(|t| !trivia(t.kind)).collect();
    let mut sites = Vec::new();
    let mut macros = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        if matches!(token.text, "(" | "[" | "{") {
            let call = i >= 2
                && tokens[i - 1].text == "!"
                && matches!(tokens[i - 2].kind, TokenKind::Ident | TokenKind::RawIdent);
            let definition =
                i >= 3 && tokens[i - 3].text == "macro_rules" && tokens[i - 2].text == "!";
            let attribute = token.text == "["
                && i >= 1
                && (tokens[i - 1].text == "#"
                    || (i >= 2 && tokens[i - 1].text == "!" && tokens[i - 2].text == "#"));
            macros.push(macros.last().copied().unwrap_or(false) || call || definition || attribute);
        } else if matches!(token.text, ")" | "]" | "}") {
            macros.pop();
        }
        let is_float = match token.kind {
            TokenKind::Ident | TokenKind::RawIdent => matches!(ident(token), "f32" | "f64"),
            TokenKind::Literal {
                kind: LiteralKind::Float { .. },
                ..
            } => {
                // Chained tuple fields lex as a float. Macro token trees can
                // instead bind that same token as a literal: use (pair.0).1.
                let integer_chain = token.text.split_once('.').is_some_and(|(a, b)| {
                    !a.is_empty()
                        && !b.is_empty()
                        && a.bytes().all(|c| c.is_ascii_digit())
                        && b.bytes().all(|c| c.is_ascii_digit())
                });
                let receiver = i >= 2
                    && tokens[i - 1].text == "."
                    && (receiver_ident(tokens[i - 2])
                        || matches!(tokens[i - 2].kind, TokenKind::Literal { .. })
                        || matches!(tokens[i - 2].text, ")" | "]" | "}"));
                !(integer_chain && receiver && !macros.last().copied().unwrap_or(false))
            }
            TokenKind::Literal {
                kind: LiteralKind::Int { .. },
                suffix_start,
            } => matches!(&token.text[suffix_start as usize..], "f32" | "f64"),
            _ => false,
        };
        if is_float {
            sites.push((token.line, token.text.into()));
        }
    }
    sites
}

#[derive(Serialize)]
pub struct Violation {
    pub path: String,
    pub line: usize,
    pub token: String,
}

pub fn scan(root: &Path) -> Result<Vec<Violation>, String> {
    fn walk(root: &Path, path: &Path, found: &mut Vec<Violation>) -> Result<(), String> {
        let mut paths: Vec<_> = fs::read_dir(path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        paths.sort();
        for path in paths {
            if path.is_dir() {
                walk(root, &path, found)?;
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let source = fs::read_to_string(&path).map_err(|e| e.to_string())?;
                let stream = tokens(&source);
                let mut sites = sites_in(&stream);
                for example in docs::examples_in(&stream)
                    .map_err(|error| format!("{}: {error}", path.display()))?
                {
                    for (line, token) in float_sites(&example.source) {
                        sites.push((example.lines[line - 1], token));
                    }
                }
                sites.sort();
                sites.dedup();
                found.extend(sites.into_iter().map(|(line, token)| {
                    Violation {
                        path: path
                            .strip_prefix(root)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/"),
                        line,
                        token,
                    }
                }));
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    for name in CRATES {
        let path = root.join("rust").join(name);
        // Missing source roots must fail closed. Fixtures can provide empty crates.
        if !path.join("src/lib.rs").is_file() {
            return Err(format!("missing {}", path.join("src/lib.rs").display()));
        }
        walk(root, &path, &mut found)?;
    }
    Ok(found)
}

/// Scans the integer-only crates under `root` and returns a [`Report`](crate::Report).
pub fn report(root: &Path) -> Result<crate::Report, String> {
    let violations = scan(root)?;
    let problems: Vec<String> = violations
        .into_iter()
        .map(|site| format!("{}:{}: float syntax {}", site.path, site.line, site.token))
        .collect();
    let summary = vec![format!(
        "float guard: {} crate(s), {} problem(s)",
        CRATES.len(),
        problems.len()
    )];
    Ok(crate::Report { problems, summary })
}

/// Executes one JSON float-guard request (`float`, `docs`, `scan`).
pub fn run_json(input: &str) -> Result<Value, String> {
    let request: Value = serde_json::from_str(input).map_err(|e| e.to_string())?;
    match request["operation"].as_str() {
        Some("float") => Ok(json!(float_sites(
            request["source"].as_str().ok_or("missing source")?
        ))),
        Some("docs") => Ok(json!(examples(
            request["source"].as_str().ok_or("missing source")?
        )?)),
        Some("scan") => Ok(json!(scan(Path::new(
            request["root"].as_str().ok_or("missing root")?
        ))?)),
        _ => Err("unknown float guard operation".into()),
    }
}
