//! The Nix expression language, lexed far enough to read a list of strings
//! out of a flake: comments, double-quoted and indented strings (with their
//! `${...}` interpolations), identifiers and single-character punctuation.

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

    /// Past a `${...}` interpolation whose `${` was just read.
    fn interpolation(&mut self) -> Result<(), String> {
        let mut depth = 1usize;
        while depth > 0 {
            let c = self
                .rest()
                .chars()
                .next()
                .ok_or_else(|| self.error("unterminated ${"))?;
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                '"' => {
                    self.at += 1;
                    self.string()?;
                    continue;
                }
                _ => {}
            }
            self.at += c.len_utf8();
        }
        Ok(())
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
    while let Some(c) = lexer.rest().chars().next() {
        let line = lexer.line();
        if c.is_whitespace() {
            lexer.at += c.len_utf8();
        } else if c == '#' {
            lexer.at = text[lexer.at..]
                .find('\n')
                .map_or(text.len(), |end| lexer.at + end);
        } else if lexer.rest().starts_with("/*") {
            let end = text[lexer.at + 2..]
                .find("*/")
                .ok_or_else(|| lexer.error("unterminated comment"))?;
            lexer.at += end + 4;
        } else if c == '"' {
            lexer.at += 1;
            found.push((line, Token::Str(lexer.string()?)));
        } else if lexer.rest().starts_with("''") {
            lexer.at += 2;
            found.push((line, Token::Str(lexer.indented()?)));
        } else if c.is_ascii_alphabetic() || c == '_' {
            let length = lexer
                .rest()
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '\'' | '-')))
                .unwrap_or(lexer.rest().len());
            found.push((line, Token::Ident(&text[lexer.at..lexer.at + length])));
            lexer.at += length;
        } else {
            found.push((line, Token::Punct(c)));
            lexer.at += c.len_utf8();
        }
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
}
