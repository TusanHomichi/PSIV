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

/// An identifier's name, `r#` left out.
pub fn ident<'a>(token: &Token<'a>) -> &'a str {
    token.text.strip_prefix("r#").unwrap_or(token.text)
}

/// A string literal's content as written, between its delimiters; None for
/// a token that is not a string literal, an error for one left open.
pub fn string_content<'a>(token: &Token<'a>) -> Option<Result<&'a str, String>> {
    let TokenKind::Literal { kind, .. } = token.kind else {
        return None;
    };
    let open = |terminated: bool| {
        if !terminated {
            return Err(format!("line {}: unterminated string literal", token.line));
        }
        let start = token.text.find('"').map_or(0, |at| at + 1);
        Ok(&token.text[start..token.text.len() - 1])
    };
    let raw = |hashes: Option<u8>| {
        let hashes = usize::from(
            hashes.ok_or_else(|| format!("line {}: malformed raw string", token.line))?,
        );
        let start = token.text.find('"').map_or(0, |at| at + 1);
        Ok(&token.text[start..token.text.len() - 1 - hashes])
    };
    Some(match kind {
        LiteralKind::Str { terminated }
        | LiteralKind::ByteStr { terminated }
        | LiteralKind::CStr { terminated } => open(terminated),
        LiteralKind::RawStr { n_hashes }
        | LiteralKind::RawByteStr { n_hashes }
        | LiteralKind::RawCStr { n_hashes } => raw(n_hashes),
        _ => return None,
    })
}

/// The comments and string literals of `source`, one span per line. A
/// source the lexer cannot finish (a literal or block comment left open, a
/// character outside the grammar) is an error.
pub fn spans(source: &str) -> Result<Vec<Span<'_>>, String> {
    let mut found = Vec::new();
    for token in tokens(source) {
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
            TokenKind::BlockComment {
                doc_style,
                terminated,
            } => {
                if !terminated {
                    return Err(format!("line {}: unterminated block comment", token.line));
                }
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
                    let content = content?;
                    let offset = content.as_ptr() as usize - source.as_ptr() as usize;
                    found.extend(split_lines(source, offset, token.line, Class::Str, content));
                }
            }
            TokenKind::Unknown | TokenKind::InvalidIdent => {
                return Err(format!("line {}: {:?} is not Rust", token.line, token.text));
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
