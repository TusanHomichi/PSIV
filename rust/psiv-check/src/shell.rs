//! Shell words the way the command-path rule has always read them: POSIX
//! `shlex` splitting on whitespace, quotes and backslashes removed, and a `#`
//! dropping the rest of the line wherever it falls, even inside a word. A line
//! with an unbalanced quote or a trailing backslash falls back to a plain
//! whitespace split.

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

/// One command line's words, quotes and comments removed.
pub fn shell_words(line: &str) -> Vec<String> {
    split(line).unwrap_or_else(|| {
        line.split(is_space)
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::shell_words;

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
