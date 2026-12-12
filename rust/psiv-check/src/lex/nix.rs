//! The Nix expression language, lexed far enough to read a flake's lists of
//! strings and the names and files it reads: comments, double-quoted and
//! indented strings (with their `${...}` interpolations, whose expressions
//! are lexed the same way), path literals, identifiers and single-character
//! punctuation.

/// One token: an identifier, a string's content, a path literal or a
/// punctuation character.
#[derive(Debug, Clone, PartialEq)]
pub enum Token<'t> {
    Ident(&'t str),
    Str(&'t str),
    /// A path literal as written: `./tools/godot-downloads.json`, `/nix/store`, `~/x` or
    /// `<nixpkgs/lib>`.
    Path(&'t str),
    /// Literal text within a computed path, never a complete path on its own.
    PathPart(&'t str),
    Punct(char),
}

/// A character of a path literal's segment (Nix's lexer, `PATH_CHAR`).
fn is_path_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'+')
}

/// The length of the path literal `rest` opens with, if it opens with one:
/// Nix's `PATH` (`a/b`, `./a`, `/a/`), `HPATH` (`~/a`) and `SPATH`
/// (`<a/b>`). A path needs a slash with a segment after it, so `a / b` is a
/// division and `a.b` a selection.
fn path_length(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let segment = |from: usize| {
        bytes.get(from..).map_or(0, |tail| {
            tail.iter().take_while(|&&byte| is_path_char(byte)).count()
        })
    };
    if bytes.first() == Some(&b'<') {
        let mut at = 1 + segment(1);
        if at == 1 {
            return None;
        }
        while bytes.get(at) == Some(&b'/') && segment(at + 1) > 0 {
            at += 1 + segment(at + 1);
        }
        return (bytes.get(at) == Some(&b'>')).then_some(at + 1);
    }
    let mut at = if bytes.first() == Some(&b'~') {
        1
    } else {
        segment(0)
    };
    let start = at;
    while bytes.get(at) == Some(&b'/') && segment(at + 1) > 0 {
        at += 1 + segment(at + 1);
    }
    if rest[at..].starts_with("/${") {
        return Some(at + 1);
    }
    if at == start {
        return None;
    }
    Some(at + usize::from(bytes.get(at) == Some(&b'/')))
}

struct Lexer<'t> {
    text: &'t str,
    at: usize,
    /// The tokens of the `${...}` interpolations read since the last token,
    /// when they are kept (`tokens_with_interpolations`).
    interpolated: Option<Vec<(usize, Token<'t>)>>,
}

impl<'t> Lexer<'t> {
    fn rest(&self) -> &'t str {
        &self.text[self.at..]
    }

    fn line(&self) -> usize {
        self.text[..self.at].matches('\n').count() + 1
    }

    fn error(&self, what: &str) -> String {
        format!("line {}: {what}", self.line())
    }

    /// Past a `${...}` interpolation whose `${` was just read: an expression,
    /// lexed like any other code, up to the `}` that closes it. Its tokens,
    /// that `}` left out, are kept when the lexer keeps them.
    fn interpolation(&mut self) -> Result<(), String> {
        let mut depth = 1usize;
        loop {
            let token = self.token()?.ok_or_else(|| self.error("unterminated ${"))?;
            match token.1 {
                Token::Punct('{') => depth += 1,
                Token::Punct('}') => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(());
                    }
                }
                _ => {}
            }
            if let Some(kept) = &mut self.interpolated {
                kept.push(token);
            }
        }
    }

    /// The next token and its line, whitespace and comments skipped; None
    /// at the end of the text.
    fn token(&mut self) -> Result<Option<(usize, Token<'t>)>, String> {
        loop {
            let rest = self.rest();
            let Some(c) = rest.chars().next() else {
                return Ok(None);
            };
            if c.is_whitespace() {
                self.at += c.len_utf8();
            } else if c == '#' {
                self.at = rest.find('\n').map_or(self.text.len(), |end| self.at + end);
            } else if let Some(comment) = rest.strip_prefix("/*") {
                let end = comment
                    .find("*/")
                    .ok_or_else(|| self.error("unterminated comment"))?;
                self.at += end + 4;
            } else {
                let mut line = self.line();
                let token = if c == '"' {
                    self.at += 1;
                    Token::Str(self.string(&mut line)?)
                } else if rest.starts_with("''") {
                    self.at += 2;
                    Token::Str(self.indented(&mut line)?)
                } else if let Some(length) = path_length(rest) {
                    let mut start = self.at;
                    self.at += length;
                    if self.rest().starts_with("${") {
                        while self.rest().starts_with("${") {
                            self.split_at_interpolation(&mut start, &mut line, Token::PathPart)?;
                            self.at += self
                                .rest()
                                .bytes()
                                .take_while(|&b| is_path_char(b) || b == b'/')
                                .count();
                        }
                        Token::PathPart(&self.text[start..self.at])
                    } else {
                        Token::Path(&rest[..length])
                    }
                } else if c.is_ascii_alphabetic() || c == '_' {
                    let length = rest
                        .find(|c: char| {
                            !(c.is_ascii_alphanumeric() || matches!(c, '_' | '\'' | '-'))
                        })
                        .unwrap_or(rest.len());
                    self.at += length;
                    Token::Ident(&rest[..length])
                } else {
                    self.at += c.len_utf8();
                    Token::Punct(c)
                };
                return Ok(Some((line, token)));
            }
        }
    }

    // Keep literal segments separate from expressions, so a comment inside
    // an expression never reappears as part of the surrounding string.
    fn split_at_interpolation(
        &mut self,
        start: &mut usize,
        line: &mut usize,
        literal: fn(&'t str) -> Token<'t>,
    ) -> Result<(), String> {
        if let Some(kept) = &mut self.interpolated {
            kept.push((*line, literal(&self.text[*start..self.at])));
        }
        self.at += 2;
        self.interpolation()?;
        if self.interpolated.is_some() {
            *start = self.at;
            *line = self.line();
        }
        Ok(())
    }

    /// A double-quoted string's content, its opening quote read.
    fn string(&mut self, line: &mut usize) -> Result<&'t str, String> {
        let mut start = self.at;
        loop {
            let c = self
                .rest()
                .chars()
                .next()
                .ok_or_else(|| self.error("unterminated string"))?;
            match c {
                '"' => {
                    self.at += 1;
                    return Ok(&self.text[start..self.at - 1]);
                }
                '\\' => {
                    self.at += 1 + self.text[self.at + 1..]
                        .chars()
                        .next()
                        .map_or(0, char::len_utf8)
                }
                '$' if self.rest().starts_with("$$") => self.at += 2,
                '$' if self.rest().starts_with("${") => {
                    self.split_at_interpolation(&mut start, line, Token::Str)?;
                }
                _ => self.at += c.len_utf8(),
            }
        }
    }

    /// An indented string's content, its opening `''` read.
    fn indented(&mut self, line: &mut usize) -> Result<&'t str, String> {
        let mut start = self.at;
        loop {
            let rest = self.rest();
            if rest.is_empty() {
                return Err(self.error("unterminated indented string"));
            }
            if rest.starts_with("'''") || rest.starts_with("''$") || rest.starts_with("''\\") {
                self.at += 3;
            } else if rest.starts_with("''") {
                self.at += 2;
                return Ok(&self.text[start..self.at - 2]);
            } else if rest.starts_with("$$") {
                self.at += 2;
            } else if rest.starts_with("${") {
                self.split_at_interpolation(&mut start, line, Token::Str)?;
            } else {
                self.at += rest.chars().next().map_or(1, char::len_utf8);
            }
        }
    }
}

/// The tokens of `text` with their lines, a string standing for its
/// interpolations; an error for a string or comment left open.
pub fn tokens(text: &str) -> Result<Vec<(usize, Token<'_>)>, String> {
    lex(text, false)
}

/// The tokens of `text` with their lines, the code of every `${...}`
/// interpolation between the literal segments that surround it.
pub fn tokens_with_interpolations(text: &str) -> Result<Vec<(usize, Token<'_>)>, String> {
    lex(text, true)
}

fn lex(text: &str, interpolations: bool) -> Result<Vec<(usize, Token<'_>)>, String> {
    let mut lexer = Lexer {
        text,
        at: 0,
        interpolated: interpolations.then(Vec::new),
    };
    let mut found = Vec::new();
    while let Some(token) = lexer.token()? {
        if let Some(kept) = &mut lexer.interpolated {
            found.append(kept);
        }
        found.push(token);
    }
    Ok(found)
}

/// The strings of the list bound to the attribute path `path`
/// (`name = [ "a" "b" ];` for `["name"]`, `passthru.testFiles = [ ... ];`
/// for `["passthru", "testFiles"]`, never the end of a longer path), the
/// first such binding; None when there is none.
pub fn string_list<'t>(tokens: &[(usize, Token<'t>)], path: &[&str]) -> Option<Vec<&'t str>> {
    if path.is_empty() {
        return None;
    }
    let binding = 2 * path.len() + 1;
    let start = (0..=tokens.len().checked_sub(binding)?).find(|&start| {
        if start > 0 && tokens[start - 1].1 == Token::Punct('.') {
            return false;
        }
        let (selection, opening) = tokens[start..start + binding].split_at(binding - 2);
        selection.iter().enumerate().all(|(at, (_, token))| {
            if at % 2 == 0 {
                *token == Token::Ident(path[at / 2])
            } else {
                *token == Token::Punct('.')
            }
        }) && opening[0].1 == Token::Punct('=')
            && opening[1].1 == Token::Punct('[')
    })?;
    let mut items = Vec::new();
    for (_, token) in &tokens[start + binding..] {
        match token {
            Token::Punct(']') => return Some(items),
            Token::Str(content) => items.push(*content),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_of_strings_with_comments_and_interpolations() {
        let text = "{ x = \"a ${b \"]\"} c\"; packTests = [\n  # \"not\" an entry\n  \"one\" /* \"no\" */ ''two''\n]; y = [ \"z\" ]; }";
        let tokens = tokens(text).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            string_list(&tokens, &["packTests"]),
            Some(vec!["one", "two"])
        );
        assert_eq!(string_list(&tokens, &["absent"]), None);
        let text =
            "{ passthru.testFiles = [ \"a\" ]; testFiles = [ \"top\" ]; passthru = [ \"b\" ]; }";
        let nested = super::tokens(text).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            string_list(&nested, &["passthru", "testFiles"]),
            Some(vec!["a"])
        );
        assert_eq!(string_list(&nested, &["testFiles"]), Some(vec!["top"]));
        assert_eq!(string_list(&nested, &["passthru", "absent"]), None);
        assert_eq!(string_list(&nested, &[]), None);
        assert!(super::tokens("x = \"open").is_err());
    }

    #[test]
    fn an_interpolation_holds_comments_strings_and_primed_names() {
        for text in [
            "probeG = \"${ /* { */ \"x\" }\";",
            "probeH = \"${ ''{'' }\";",
            "probeI = ''a ${ # {\n b } c'';",
            "probeJ = \"${ a'' }\";",
            "probeK = \"${ { b = \"}\"; }.b }\";",
            "escA = \"$${\";",
            "escB = ''$${'';",
            "escC = \"$$${\"a\"}\";",
        ] {
            let tokens = tokens(text).unwrap_or_else(|error| panic!("{text}: {error}"));
            assert_eq!(tokens.len(), 4, "{text}: {tokens:?}");
        }
        for text in [
            "x = \"${ /* open }\";",
            "x = \"${ ''open }\";",
            "x = \"${ y \";",
            "x = \"${ \"open }\";",
            "x = \"$$${ y \";",
        ] {
            assert!(tokens(text).is_err(), "{text}");
        }
    }

    fn paths(text: &str) -> Vec<&str> {
        tokens(text)
            .unwrap_or_else(|error| panic!("{text}: {error}"))
            .into_iter()
            .filter_map(|(_, token)| match token {
                Token::Path(path) => Some(path),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn path_literals_are_one_token_and_a_division_or_selection_is_not() {
        assert_eq!(
            paths("readFile ./data/x-y.json; a/b; /nix/store/; ~/c; <nixpkgs/lib>"),
            [
                "./data/x-y.json",
                "a/b",
                "/nix/store/",
                "~/c",
                "<nixpkgs/lib>"
            ]
        );
        for text in [
            "a / b",
            "a // b",
            "a.b.c",
            "x < y && z > w",
            "<a b>",
            "~ /",
            "a /* c */",
        ] {
            assert!(paths(text).is_empty(), "{text}");
        }
        let tokens = tokens("f ./p.json)").unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            tokens
                .iter()
                .map(|(_, token)| token.clone())
                .collect::<Vec<_>>(),
            [
                Token::Ident("f"),
                Token::Path("./p.json"),
                Token::Punct(')')
            ]
        );
    }

    #[test]
    fn interpolations_are_read_only_when_asked() {
        let text = "{ a = \"x ${b.c { d = \"${e}\"; }} y\"; f = ./g/h; }";
        let outer = tokens(text).unwrap_or_else(|error| panic!("{error}"));
        assert!(!outer.contains(&(1, Token::Ident("b"))));
        let every: Vec<Token> = tokens_with_interpolations(text)
            .unwrap_or_else(|error| panic!("{error}"))
            .into_iter()
            .map(|(_, token)| token)
            .collect();
        assert_eq!(
            every,
            [
                Token::Punct('{'),
                Token::Ident("a"),
                Token::Punct('='),
                Token::Str("x "),
                Token::Ident("b"),
                Token::Punct('.'),
                Token::Ident("c"),
                Token::Punct('{'),
                Token::Ident("d"),
                Token::Punct('='),
                Token::Str(""),
                Token::Ident("e"),
                Token::Str(""),
                Token::Punct(';'),
                Token::Punct('}'),
                Token::Str(" y"),
                Token::Punct(';'),
                Token::Ident("f"),
                Token::Punct('='),
                Token::Path("./g/h"),
                Token::Punct(';'),
                Token::Punct('}'),
            ]
        );
    }
}
