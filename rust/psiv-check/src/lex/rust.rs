//! Rust source through `ra_ap_rustc_lexer`, the compiler's own lexer.

use ra_ap_rustc_lexer::{DocStyle, FrontmatterAllowed, LiteralKind, TokenKind};

use super::{Class, Span, opens_line, split_lines};

/// One token: its kind, its text and the line it starts on.
#[derive(Clone, Copy)]
pub struct Token<'a> {
    pub kind: TokenKind,
    pub text: &'a str,
    pub line: usize,
    pub offset: usize,
}

/// Every token of `source`, whitespace and comments included.
pub fn tokens(source: &str) -> Vec<Token<'_>> {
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
                offset,
            };
            offset = end;
            line += text.bytes().filter(|&b| b == b'\n').count();
            result
        })
        .collect()
}

/// Whitespace and comments: what sits between the tokens of the grammar.
pub fn trivia(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
    )
}

/// The tokens of the grammar among `tokens`: trivia left out.
pub fn code_tokens<'a>(tokens: &[Token<'a>]) -> Vec<Token<'a>> {
    tokens
        .iter()
        .filter(|token| !trivia(token.kind))
        .copied()
        .collect()
}

/// Why the lexer could not finish `token`, if it could not: a string
/// literal or block comment left open, a raw string's malformed hashes, or
/// a character outside the grammar.
pub fn error(token: &Token) -> Option<String> {
    let what = match token.kind {
        TokenKind::BlockComment {
            terminated: false, ..
        } => "unterminated block comment".to_owned(),
        TokenKind::Literal {
            kind:
                LiteralKind::Str { terminated: false }
                | LiteralKind::ByteStr { terminated: false }
                | LiteralKind::CStr { terminated: false },
            ..
        } => "unterminated string literal".to_owned(),
        TokenKind::Literal {
            kind:
                LiteralKind::RawStr { n_hashes: None }
                | LiteralKind::RawByteStr { n_hashes: None }
                | LiteralKind::RawCStr { n_hashes: None },
            ..
        } => "malformed raw string".to_owned(),
        TokenKind::Unknown | TokenKind::InvalidIdent => format!("{:?} is not Rust", token.text),
        _ => return None,
    };
    Some(format!("line {}: {what}", token.line))
}

/// An identifier's name, `r#` left out.
pub fn ident<'a>(token: &Token<'a>) -> &'a str {
    token.text.strip_prefix("r#").unwrap_or(token.text)
}

/// A string literal's content as written, between its delimiters; None for
/// a token that is not a whole string literal (`error` says why one is not).
pub fn string_content<'a>(token: &Token<'a>) -> Option<&'a str> {
    let TokenKind::Literal { kind, .. } = token.kind else {
        return None;
    };
    let hashes = match kind {
        LiteralKind::Str { terminated: true }
        | LiteralKind::ByteStr { terminated: true }
        | LiteralKind::CStr { terminated: true } => 0,
        LiteralKind::RawStr { n_hashes }
        | LiteralKind::RawByteStr { n_hashes }
        | LiteralKind::RawCStr { n_hashes } => usize::from(n_hashes?),
        _ => return None,
    };
    let start = token.text.find('"')? + 1;
    token.text.get(start..token.text.len() - 1 - hashes)
}

/// The comments and string literals of `source`, one span per line. A
/// source the lexer cannot finish (`error`) is an error.
pub fn spans(source: &str) -> Result<Vec<Span<'_>>, String> {
    let mut found = Vec::new();
    for token in tokens(source) {
        if let Some(error) = error(&token) {
            return Err(error);
        }
        match token.kind {
            TokenKind::LineComment { doc_style } => {
                let marker = 2 + usize::from(doc_style.is_some());
                let text = &token.text[marker..];
                found.push(Span {
                    offset: token.offset + marker,
                    line: token.line,
                    class: Class::Comment,
                    text: text.strip_suffix('\r').unwrap_or(text),
                    own_line: opens_line(source, token.offset),
                });
            }
            TokenKind::BlockComment { doc_style, .. } => {
                let marker = match doc_style {
                    Some(DocStyle::Outer | DocStyle::Inner) => 3,
                    None => 2,
                };
                let text = &token.text[marker..token.text.len() - 2];
                found.extend(split_lines(
                    source,
                    token.offset + marker,
                    token.line,
                    Class::Comment,
                    text,
                ));
            }
            TokenKind::Literal { .. } => {
                if let Some(content) = string_content(&token) {
                    let offset = content.as_ptr() as usize - source.as_ptr() as usize;
                    found.extend(split_lines(source, offset, token.line, Class::Str, content));
                }
            }
            _ => {}
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(source: &str) -> Vec<(usize, Class, &str, bool)> {
        spans(source)
            .unwrap_or_else(|error| panic!("{error}"))
            .into_iter()
            .map(|span| (span.line, span.class, span.text, span.own_line))
            .collect()
    }

    #[test]
    fn comments_and_strings_come_out_by_line() {
        let source = "//! Crate doc.\nlet a = \"x\"; // tail\n/* one\n two */\nlet b = r#\"raw \"q\"\"#;\n/// Item doc.\n";
        assert_eq!(
            texts(source),
            [
                (1, Class::Comment, " Crate doc.", true),
                (2, Class::Str, "x", false),
                (2, Class::Comment, " tail", false),
                (3, Class::Comment, " one", false),
                (4, Class::Comment, " two ", false),
                (5, Class::Str, "raw \"q\"", false),
                (6, Class::Comment, " Item doc.", true),
            ]
        );
    }

    #[test]
    fn code_is_not_text() {
        // A field that reads like a file name (spelled at run time, so this
        // file names none) and a path expression are code, not text.
        let field = ["self", "md"].join(".");
        assert!(texts(&format!("let x = {field}; use crate::rust::kit;\n")).is_empty());
    }

    #[test]
    fn a_source_left_open_does_not_lex() {
        assert!(spans("let a = \"open;\n").is_err());
        assert!(spans("/* open\n").is_err());
    }
}
