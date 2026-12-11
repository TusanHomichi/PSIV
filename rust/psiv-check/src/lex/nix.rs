//! The Nix expression language, lexed far enough to read a list of strings
//! out of a flake: comments, double-quoted and indented strings (with their
//! `${...}` interpolations, whose expressions are lexed the same way),
//! identifiers and single-character punctuation.

/// One token: an identifier, a string's content or a punctuation character.
#[derive(Debug, Clone, PartialEq)]
pub enum Token<'t> {
    Ident(&'t str),
    Str(&'t str),
    Punct(char),
}

struct Lexer<'t> {
    text: &'t str,
    at: usize,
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
    /// lexed like any other code, up to the `}` that closes it.
    fn interpolation(&mut self) -> Result<(), String> {
        let mut depth = 1usize;
        while depth > 0 {
            match self.token()? {
                None => return Err(self.error("unterminated ${")),
                Some((_, Token::Punct('{'))) => depth += 1,
                Some((_, Token::Punct('}'))) => depth -= 1,
                Some(_) => {}
            }
        }
        Ok(())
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
                let line = self.line();
                let token = if c == '"' {
                    self.at += 1;
                    Token::Str(self.string()?)
                } else if rest.starts_with("''") {
                    self.at += 2;
                    Token::Str(self.indented()?)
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

    /// A double-quoted string's content, its opening quote read.
    fn string(&mut self) -> Result<&'t str, String> {
        let start = self.at;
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
                    self.at += 2;
                    self.interpolation()?;
                }
                _ => self.at += c.len_utf8(),
            }
        }
    }

    /// An indented string's content, its opening `''` read.
    fn indented(&mut self) -> Result<&'t str, String> {
        let start = self.at;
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
                self.at += 2;
                self.interpolation()?;
            } else {
                self.at += rest.chars().next().map_or(1, char::len_utf8);
            }
        }
    }
}

/// The tokens of `text` with their lines; an error for a string or comment
/// left open.
pub fn tokens(text: &str) -> Result<Vec<(usize, Token<'_>)>, String> {
    let mut lexer = Lexer { text, at: 0 };
    let mut found = Vec::new();
    while let Some(token) = lexer.token()? {
        found.push(token);
    }
    Ok(found)
}

/// The strings of the list bound to `name` (`name = [ "a" "b" ];`), the
/// first such binding; None when there is none.
pub fn string_list<'t>(tokens: &[(usize, Token<'t>)], name: &str) -> Option<Vec<&'t str>> {
    let start = tokens.windows(3).position(|window| {
        window[0].1 == Token::Ident(name)
            && window[1].1 == Token::Punct('=')
            && window[2].1 == Token::Punct('[')
    })?;
    let mut items = Vec::new();
    for (_, token) in &tokens[start + 3..] {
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
        assert_eq!(string_list(&tokens, "packTests"), Some(vec!["one", "two"]));
        assert_eq!(string_list(&tokens, "absent"), None);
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
}
