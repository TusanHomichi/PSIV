//! The text a source gives the path check, read by its grammar: Markdown's
//! prose (`markdown::Document`), and the comments and string literals of
//! code (`lex`), with a shell script's code besides. Consecutive comments
//! alone on their lines are one piece, so a quoted section name may wrap
//! across them.

use crate::lex::rust::{Token, ident, string_content, tokens, trivia};
use crate::lex::{Class, Span, spans};
use crate::markdown::{Document, Piece};
use ra_ap_rustc_lexer::{LiteralKind, TokenKind};

/// A path built on a Rust crate's directory: `(line, the string's offset,
/// the path)`, from `concat!(env!("CARGO_MANIFEST_DIR"), "/x")` or
/// `Path::new(env!("CARGO_MANIFEST_DIR")).join("x")`.
pub fn manifest_paths(source: &str) -> Vec<(usize, usize, &str)> {
    let code: Vec<Token> = tokens(source)
        .into_iter()
        .filter(|token| !trivia(token.kind))
        .collect();
    let is = |at: usize, text: &str| code.get(at).is_some_and(|token| token.text == text);
    let mut found = Vec::new();
    for (at, token) in code.iter().enumerate() {
        let opens = matches!(token.kind, TokenKind::Ident) && ident(token) == "env";
        let named = code.get(at + 3).is_some_and(|name| {
            string_content(name).is_some_and(|content| content == Ok("CARGO_MANIFEST_DIR"))
        });
        if !(opens && is(at + 1, "!") && is(at + 2, "(") && named && is(at + 4, ")")) {
            continue;
        }
        let mut next = at + 5;
        if is(next, ")") {
            next += 1;
        }
        if is(next, ",") {
            next += 1;
        } else if is(next, ".") && is(next + 1, "join") && is(next + 2, "(") {
            next += 3;
        } else {
            continue;
        }
        let Some(path) = code.get(next) else { continue };
        if let TokenKind::Literal {
            kind: LiteralKind::Str { terminated: true },
            ..
        } = path.kind
        {
            let content = &path.text[1..path.text.len() - 1];
            if !content.contains(['"', '\n']) {
                found.push((path.line, path.offset + 1, content));
            }
        }
    }
    found
}

/// `text` with a regular expression's escaped dot read as a dot: `\.` (any
/// number of backslashes) is `.`.
fn unescape_dots(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending = 0;
    for c in text.chars() {
        match c {
            '\\' => pending += 1,
            '.' => {
                pending = 0;
                out.push('.');
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', pending));
                pending = 0;
                out.push(c);
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', pending));
    out
}

/// The pieces of free text in the source `name`, the string literals at
/// `skip` offsets left out; an error when the source does not lex.
pub fn pieces(name: &str, text: &str, skip: &[usize]) -> Result<Vec<Piece>, String> {
    if name.ends_with(".md") {
        return Ok(Document::parse(text).pieces);
    }
    let Some(spans) = spans(name, text) else {
        return Ok(Vec::new());
    };
    let python = name.ends_with(".py");
    let mut pieces = Vec::new();
    let mut run: Option<(usize, Piece)> = None;
    for span in spans? {
        if skip.contains(&span.offset) {
            continue;
        }
        let Span {
            line,
            class,
            own_line,
            ..
        } = span;
        let text = if python {
            unescape_dots(span.text)
        } else {
            span.text.to_owned()
        };
        if class == Class::Comment && own_line {
            match run.as_mut() {
                Some((last, piece)) if *last + 1 == line => {
                    piece.push(" ", line);
                    piece.push(text.trim(), line);
                    *last = line;
                }
                _ => {
                    pieces.extend(run.take().map(|(_, piece)| piece));
                    let mut piece = Piece::default();
                    piece.push(text.trim(), line);
                    run = Some((line, piece));
                }
            }
            continue;
        }
        pieces.extend(run.take().map(|(_, piece)| piece));
        let mut piece = Piece::default();
        piece.push(&text, line);
        pieces.push(piece);
    }
    pieces.extend(run.take().map(|(_, piece)| piece));
    Ok(pieces)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_paths_on_one_line_or_several() {
        let source = "let a = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/routes/main.json\");\nlet b = Path::new(env!(\"CARGO_MANIFEST_DIR\"))\n    .join(\"../x\");\n";
        let found: Vec<(usize, &str)> = manifest_paths(source)
            .into_iter()
            .map(|(line, _, path)| (line, path))
            .collect();
        assert_eq!(found, [(1, "/routes/main.json"), (3, "../x")]);
    }

    #[test]
    fn comment_runs_join_and_python_dots_unescape() {
        let source = "x = 1\n# see `docs/a.md` \"Post-Rika northern\n# crossing\".\ny = r\"tools/godot\\.py\"  # tail\n";
        let texts: Vec<String> = pieces("a.py", source, &[])
            .unwrap_or_else(|error| panic!("{error}"))
            .into_iter()
            .map(|piece| piece.text)
            .collect();
        assert_eq!(
            texts,
            [
                "see `docs/a.md` \"Post-Rika northern crossing\".",
                "tools/godot.py",
                " tail"
            ]
        );
    }
}
