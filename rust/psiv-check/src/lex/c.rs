//! C source: `//` and `/* */` comments, string and character literals.

use super::{Class, Span, opens_line, split_lines};

/// The comments and string literals of a C source, one span per line; an
/// error for a comment or literal left open.
pub fn spans(text: &str) -> Result<Vec<Span<'_>>, String> {
    let bytes = text.as_bytes();
    let line_at = |at: usize| text[..at].matches('\n').count() + 1;
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'/' if bytes.get(at + 1) == Some(&b'/') => {
                let end = text[at..]
                    .find('\n')
                    .map_or(text.len(), |length| at + length);
                let comment = &text[at + 2..end];
                found.push(Span {
                    offset: at + 2,
                    line: line_at(at),
                    class: Class::Comment,
                    text: comment.strip_suffix('\r').unwrap_or(comment),
                    own_line: opens_line(text, at),
                });
                at = end;
            }
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                let length = text[at + 2..]
                    .find("*/")
                    .ok_or_else(|| format!("line {}: unterminated comment", line_at(at)))?;
                let comment = &text[at + 2..at + 2 + length];
                found.extend(split_lines(
                    text,
                    at + 2,
                    line_at(at),
                    Class::Comment,
                    comment,
                ));
                at += length + 4;
            }
            quote @ (b'"' | b'\'') => {
                let start = at + 1;
                let mut end = start;
                loop {
                    match bytes.get(end) {
                        Some(b'\\') => end += 2,
                        Some(b'\n') | None => {
                            return Err(format!("line {}: unterminated literal", line_at(at)));
                        }
                        Some(byte) if *byte == quote => break,
                        Some(_) => end += 1,
                    }
                }
                if quote == b'"' {
                    found.extend(split_lines(
                        text,
                        start,
                        line_at(at),
                        Class::Str,
                        &text[start..end],
                    ));
                }
                at = end + 1;
            }
            _ => at += 1,
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_strings_skip_code_and_characters() {
        let text = "#include \"a.h\" // one\nchar q = '\"'; /* two\n three */ x = \"s\\\"t\";\n";
        let found: Vec<(usize, Class, &str)> = spans(text)
            .unwrap_or_else(|error| panic!("{error}"))
            .into_iter()
            .map(|span| (span.line, span.class, span.text))
            .collect();
        assert_eq!(
            found,
            [
                (1, Class::Str, "a.h"),
                (1, Class::Comment, " one"),
                (2, Class::Comment, " two"),
                (3, Class::Comment, " three "),
                (3, Class::Str, "s\\\"t"),
            ]
        );
        assert!(spans("/* open").is_err());
    }
}
