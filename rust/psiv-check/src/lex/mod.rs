//! The text of a source file, read by the file's own grammar: its comments,
//! its string literals and, where the language writes paths as bare words
//! (shell), its code. Each lexer reports every piece with its byte offset
//! and line, one span per source line, so a check reads free text without
//! mistaking code, delimiters or another language's syntax for it.
//!
//! A source that does not lex is an error the caller reports: a check never
//! passes a file it could not read.

pub mod c;
pub mod json;
pub mod nix;
pub mod python;
pub mod rust;

/// What a span of source text is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// A comment's text, its marker left out.
    Comment,
    /// A string literal's content, as written (escapes undecoded).
    Str,
    /// Code a language writes words and paths in directly (shell).
    Code,
}

/// One line of one piece of a source's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span<'t> {
    /// Byte offset of `text` in the source.
    pub offset: usize,
    /// 1-based line number.
    pub line: usize,
    pub class: Class,
    pub text: &'t str,
    /// A line comment alone on its line: consecutive ones read as one run.
    pub own_line: bool,
}

/// The source's lines of `text` from byte `offset` on `line`, one span each.
pub(crate) fn split_lines<'t>(
    source: &'t str,
    offset: usize,
    line: usize,
    class: Class,
    text: &'t str,
) -> impl Iterator<Item = Span<'t>> {
    let base = text.as_ptr() as usize - source.as_ptr() as usize;
    debug_assert_eq!(base, offset);
    let mut at = 0;
    text.split('\n').enumerate().map(move |(index, piece)| {
        let span = Span {
            offset: offset + at,
            line: line + index,
            class,
            text: piece.strip_suffix('\r').unwrap_or(piece),
            own_line: false,
        };
        at += piece.len() + 1;
        span
    })
}

/// Whether only whitespace comes before byte `offset` on its line.
pub(crate) fn opens_line(source: &str, offset: usize) -> bool {
    let start = source[..offset].rfind('\n').map_or(0, |at| at + 1);
    source[start..offset].chars().all(char::is_whitespace)
}

/// The spans of the source `name`, by its suffix; None for a suffix no
/// lexer reads.
pub fn spans<'t>(name: &str, text: &'t str) -> Option<Result<Vec<Span<'t>>, String>> {
    let suffix = name.rsplit_once('.').map_or("", |(_, suffix)| suffix);
    Some(match suffix {
        "rs" => rust::spans(text),
        "py" | "gd" => python::spans(text),
        "sh" => Ok(crate::shell::spans(text)),
        "c" | "h" => c::spans(text),
        "json" => json::spans(text),
        _ => return None,
    })
}
