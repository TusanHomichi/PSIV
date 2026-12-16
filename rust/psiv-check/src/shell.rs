//! Shell words the way the command-path rule has always read them: POSIX
//! `shlex` splitting on whitespace, quotes and backslashes removed, and a `#`
//! dropping the rest of the line wherever it falls, even inside a word. A line
//! with an unbalanced quote or a trailing backslash falls back to a plain
//! whitespace split.

use crate::lex::{Class, Span};
use crate::text::is_space;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Blank,
    Word,
    Quote(char),
    Escape(Escaped),
}

#[derive(Clone, Copy, PartialEq)]
enum Escaped {
    Word,
    Double,
}

fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// The words of one command line, or None when a quote is never closed or the
/// line ends in an escape.
fn split(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut token = String::new();
    let mut quoted = false;
    let mut state = State::Blank;
    let mut chars = line.chars();
    loop {
        let next = chars.next();
        match (state, next) {
            (State::Quote(_) | State::Escape(_), None) => return None,
            (_, None) => break,
            (State::Blank | State::Word, Some(c)) if is_blank(c) => {
                if !token.is_empty() || quoted {
                    words.push(std::mem::take(&mut token));
                    quoted = false;
                }
                state = State::Blank;
            }
            (State::Blank | State::Word, Some('#')) => break,
            (State::Blank | State::Word, Some(c @ ('\'' | '"'))) => state = State::Quote(c),
            (State::Blank | State::Word, Some('\\')) => state = State::Escape(Escaped::Word),
            (State::Blank | State::Word, Some(c)) => {
                token.push(c);
                state = State::Word;
            }
            (State::Quote(quote), Some(c)) => {
                quoted = true;
                if c == quote {
                    state = State::Word;
                } else if c == '\\' && quote == '"' {
                    state = State::Escape(Escaped::Double);
                } else {
                    token.push(c);
                }
            }
            (State::Escape(from), Some(c)) => {
                if from == Escaped::Double && c != '"' && c != '\\' {
                    token.push('\\');
                }
                token.push(c);
                state = match from {
                    Escaped::Word => State::Word,
                    Escaped::Double => State::Quote('"'),
                };
            }
        }
    }
    if !token.is_empty() || quoted {
        words.push(token);
    }
    Some(words)
}

/// The `(name, value)` of a `NAME=value` word: a shell variable assignment.
pub fn assignment(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    let is_name = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    is_name.then_some((name, value))
}

/// One command line's words, quotes and comments removed.
pub fn shell_words(line: &str) -> Vec<String> {
    split(line).unwrap_or_else(|| {
        line.split(is_space)
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect()
    })
}

/// Shell source through the last character before an unquoted comment.
pub(crate) fn without_comment(line: &str) -> &str {
    comment_start(line).map_or(line, |offset| &line[..offset])
}

/// The byte offset of the `#` that opens a comment on one line of a shell
/// script: one outside quotes at the start of a word, so `$#` and `${#x}`
/// are not comments. A backslash escapes the next character outside single
/// quotes, where it is literal.
fn comment_start(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(b'\'') if byte == b'\'' => quote = None,
            Some(b'\'') => {}
            _ if byte == b'\\' => index += 1,
            Some(_) if byte == b'"' => quote = None,
            Some(_) => {}
            None if matches!(byte, b'"' | b'\'') => quote = Some(byte),
            None if byte == b'#'
                && (index == 0 || matches!(bytes[index - 1], b' ' | b'\t' | b';')) =>
            {
                return Some(index);
            }
            None => {}
        }
        index += 1;
    }
    None
}

/// The code and comments of a shell script, one span each per line: shell
/// writes paths as bare words, so its code is text a check reads.
pub fn spans(text: &str) -> Vec<Span<'_>> {
    let mut found = Vec::new();
    let mut offset = 0;
    for (index, line) in text.split('\n').enumerate() {
        let start = offset;
        offset += line.len() + 1;
        let line = line.strip_suffix('\r').unwrap_or(line);
        let (code, comment) = match comment_start(line) {
            Some(at) => (&line[..at], Some(at)),
            None => (line, None),
        };
        if !code.trim().is_empty() {
            found.push(Span {
                offset: start,
                line: index + 1,
                class: Class::Code,
                text: code,
                own_line: false,
            });
        }
        if let Some(at) = comment {
            found.push(Span {
                offset: start + at + 1,
                line: index + 1,
                class: Class::Comment,
                text: &line[at + 1..],
                own_line: code.trim().is_empty(),
            });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_open_words_outside_quotes() {
        let found: Vec<(Class, &str)> = spans("echo \"a # b\" 'c\\' # d\n# e\nx=${#y} $# z\\# w\n")
            .into_iter()
            .map(|span| (span.class, span.text))
            .collect();
        assert_eq!(
            found,
            [
                (Class::Code, "echo \"a # b\" 'c\\' "),
                (Class::Comment, " d"),
                (Class::Comment, " e"),
                (Class::Code, "x=${#y} $# z\\# w"),
            ]
        );
    }

    #[test]
    fn assignments_name_a_variable() {
        assert_eq!(assignment("PYTHONPATH=."), Some(("PYTHONPATH", ".")));
        assert_eq!(assignment("_X1="), Some(("_X1", "")));
        for word in ["--test-threads=1", "1X=a", "a-b=c", "=x", "plain"] {
            assert_eq!(assignment(word), None, "{word}");
        }
    }

    #[test]
    fn words_quotes_escapes_and_comments() {
        assert_eq!(shell_words("a#b c 'd' \"e\\\"f\" g\\ h # x"), ["a"]);
        assert_eq!(shell_words("echo ${#x} done"), ["echo", "${"]);
        assert_eq!(shell_words("a \"\" b"), ["a", "", "b"]);
        assert_eq!(
            shell_words("a 'b\\c' \"d\\e\\\\f\\$g\""),
            ["a", "b\\c", "d\\e\\f\\$g"]
        );
        assert_eq!(
            shell_words("c 'd' \"e\\\"f\" g\\ h # x"),
            ["c", "d", "e\"f", "g h"]
        );
        assert_eq!(shell_words("a 'b"), ["a", "'b"]);
        assert_eq!(shell_words("a \\"), ["a", "\\"]);
    }
}
