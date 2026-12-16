//! The comments, strings and docstrings of a Python module, read without
//! Python. GDScript shares the lexical rules this reads (`#` comments,
//! quoted and triple-quoted strings, brackets and indentation), so its
//! sources are read here too.
//!
//! A small tokenizer follows Python's lexical rules (string prefixes, triple
//! quotes, escapes, f-string replacement fields, bracket nesting, backslash
//! continuations and indentation) far enough to tell a `#` comment from text
//! inside a string, and to find each docstring: a statement made only of
//! plain string literals that opens a module, a `class` or a `def` body.
//! Comments come out in source order, then docstring lines in the order a
//! breadth-first walk of the syntax tree meets their owners (shallower first,
//! then source order). A module the tokenizer cannot finish (an unterminated
//! string or bracket) gives the comments read before the error and no
//! docstrings.

use super::{Class, Span, opens_line, split_lines};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Kind {
    Name(String),
    Op(String),
    /// A string literal; `plain` when it has no `b`, `f` or `t` prefix.
    Str {
        plain: bool,
        raw: bool,
        spelling: String,
    },
    Number,
}

#[derive(Debug, Clone)]
pub(crate) struct Token {
    pub(crate) kind: Kind,
    pub(crate) line: usize,
    end_line: usize,
}

/// One logical line: its indentation column and its tokens.
struct Logical {
    indent: usize,
    tokens: Vec<Token>,
}

/// A tokenizer error: the module does not tokenize.
struct Broken;

struct Lexer {
    chars: Vec<char>,
    at: usize,
    line: usize,
    /// `(line, first char, end char)` of each comment, `#` included.
    comments: Vec<(usize, usize, usize)>,
    /// `(line, first char, end char)` of each string's content, outside
    /// f-string replacement fields.
    strings: Vec<(usize, usize, usize)>,
    /// How many f-string replacement fields the lexer is inside.
    fields: usize,
    expressions: Vec<Vec<Token>>,
}

const PREFIXES: [&str; 11] = ["r", "u", "b", "br", "rb", "f", "fr", "rf", "t", "tr", "rt"];

fn ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn ident_continue(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

impl Lexer {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.at + offset).copied()
    }

    fn comment(&mut self) {
        let start = self.at;
        while self.peek().is_some_and(|c| c != '\n') {
            self.at += 1;
        }
        self.comments.push((self.line, start, self.at));
    }

    fn ident(&mut self) -> String {
        let start = self.at;
        while self.peek().is_some_and(ident_continue) {
            self.at += 1;
        }
        self.chars[start..self.at].iter().collect()
    }

    fn is_quote(c: Option<char>) -> bool {
        matches!(c, Some('"' | '\''))
    }

    /// A string literal starting at its opening quote, its prefix read.
    fn string(&mut self, prefix: &str) -> Result<Token, Broken> {
        let line = self.line;
        let prefix = prefix.to_lowercase();
        let formatted = prefix.contains(['f', 't']);
        let raw = prefix.contains('r');
        let quote = self.peek().ok_or(Broken)?;
        let triple = self.peek_at(1) == Some(quote) && self.peek_at(2) == Some(quote);
        let width = if triple { 3 } else { 1 };
        self.at += width;
        let start = self.at;
        let spelling = self.string_body(quote, triple, formatted, raw)?;
        if self.fields == 0 {
            self.strings.push((line, start, self.at - width));
        }
        let plain = !formatted && !prefix.contains('b');
        Ok(Token {
            kind: Kind::Str {
                plain,
                raw,
                spelling,
            },
            line,
            end_line: self.line,
        })
    }

    fn closes(&self, quote: char, triple: bool) -> bool {
        self.peek() == Some(quote)
            && (!triple || (self.peek_at(1) == Some(quote) && self.peek_at(2) == Some(quote)))
    }

    /// A line break inside a string: allowed only in a triple-quoted one.
    fn string_newline(&mut self, triple: bool) -> Result<(), Broken> {
        if !triple {
            return Err(Broken);
        }
        self.line += 1;
        self.at += 1;
        Ok(())
    }

    fn string_body(
        &mut self,
        quote: char,
        triple: bool,
        formatted: bool,
        raw: bool,
    ) -> Result<String, Broken> {
        let mut literal = String::new();
        let mut start = self.at;
        loop {
            let c = self.peek().ok_or(Broken)?;
            if self.closes(quote, triple) {
                literal.extend(&self.chars[start..self.at]);
                self.at += if triple { 3 } else { 1 };
                return Ok(literal);
            }
            match c {
                '\\' => {
                    self.at += 1;
                    match self.peek() {
                        None => return Err(Broken),
                        Some('\n') => {
                            self.line += 1;
                            self.at += 1;
                        }
                        Some('{' | '}') if formatted => {}
                        Some(_) => self.at += 1,
                    }
                }
                '\n' => self.string_newline(triple)?,
                '{' if formatted && self.peek_at(1) == Some('{') => self.at += 2,
                '{' if formatted => {
                    // The expression has its own tokens. Keep a separator so
                    // literals on either side cannot form a new name.
                    literal.extend(&self.chars[start..self.at]);
                    literal.push_str("{}");
                    self.at += 1;
                    self.replacement_field(quote, triple, raw)?;
                    start = self.at;
                }
                _ => self.at += 1,
            }
        }
    }

    /// An f-string's `{...}` after its `{`: an expression, then an optional
    /// format spec, up to the `}` that closes it.
    fn replacement_field(&mut self, quote: char, triple: bool, raw: bool) -> Result<(), Broken> {
        self.fields += 1;
        let field = self.field_body(quote, triple, raw);
        self.fields -= 1;
        field
    }

    /// Keep expressions separate from the surrounding string literal.
    /// Their tokens belong to the launch checks, never the outer docstring.
    fn field_body(&mut self, quote: char, triple: bool, raw: bool) -> Result<(), Broken> {
        let mut depth = 0usize;
        let mut expression = Vec::new();
        loop {
            let c = self.peek().ok_or(Broken)?;
            match c {
                '\n' => self.string_newline(triple)?,
                ' ' | '\t' | '\x0c' => self.at += 1,
                '#' => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                '\\' if self.peek_at(1) == Some('\n') => {
                    self.line += 1;
                    self.at += 2;
                }
                '}' | ':' if depth == 0 => {
                    self.at += 1;
                    self.expressions.push(expression);
                    return if c == ':' {
                        self.format_spec(quote, triple, raw)
                    } else {
                        Ok(())
                    };
                }
                _ => expression.push(self.code_token(c, &mut depth)?),
            }
        }
    }

    fn code_token(&mut self, c: char, depth: &mut usize) -> Result<Token, Broken> {
        let line = self.line;
        let token = |kind| Token {
            kind,
            line,
            end_line: line,
        };
        Ok(match c {
            '"' | '\'' => self.string("")?,
            c if ident_start(c) => {
                let name = self.ident();
                if PREFIXES.contains(&name.to_lowercase().as_str()) && Self::is_quote(self.peek()) {
                    self.string(&name)?
                } else {
                    token(Kind::Name(name))
                }
            }
            c if c.is_ascii_digit()
                || (c == '.' && self.peek_at(1).is_some_and(|d| d.is_ascii_digit())) =>
            {
                while self
                    .peek()
                    .is_some_and(|d| d.is_alphanumeric() || d == '_' || d == '.')
                {
                    self.at += 1;
                }
                token(Kind::Number)
            }
            ':' if self.peek_at(1) == Some('=') => {
                self.at += 2;
                token(Kind::Op(":=".to_owned()))
            }
            _ => {
                match c {
                    '(' | '[' | '{' => *depth += 1,
                    ')' | ']' | '}' => *depth = depth.saturating_sub(1),
                    '\\' => return Err(Broken),
                    _ => {}
                }
                self.at += 1;
                token(Kind::Op(c.to_string()))
            }
        })
    }

    /// Format spec literals stay visible to the launch checks as their own
    /// string tokens; nested replacement fields keep their expression tokens.
    fn format_spec(&mut self, quote: char, triple: bool, raw: bool) -> Result<(), Broken> {
        let mut literal = String::new();
        let mut line = self.line;
        loop {
            let c = self.peek().ok_or(Broken)?;
            if self.closes(quote, triple) {
                return Err(Broken);
            }
            match c {
                '{' => {
                    self.flush_format_literal(&mut literal, line, raw);
                    self.at += 1;
                    self.replacement_field(quote, triple, raw)?;
                    line = self.line;
                }
                '}' => {
                    self.flush_format_literal(&mut literal, line, raw);
                    self.at += 1;
                    return Ok(());
                }
                '\n' => {
                    if literal.is_empty() {
                        line = self.line;
                    }
                    literal.push('\n');
                    self.string_newline(triple)?;
                }
                _ => {
                    if literal.is_empty() {
                        line = self.line;
                    }
                    literal.push(c);
                    self.at += 1;
                }
            }
        }
    }

    fn flush_format_literal(&mut self, literal: &mut String, line: usize, raw: bool) {
        if literal.is_empty() {
            return;
        }
        self.expressions.push(vec![Token {
            kind: Kind::Str {
                plain: false,
                raw,
                spelling: std::mem::take(literal),
            },
            line,
            end_line: self.line,
        }]);
    }

    fn indentation(&mut self) -> usize {
        let mut column = 0;
        while let Some(c) = self.peek() {
            match c {
                ' ' => column += 1,
                '\t' => column = (column / 8 + 1) * 8,
                '\x0c' => column = 0,
                _ => break,
            }
            self.at += 1;
        }
        column
    }

    /// The logical lines of the module; the comments are collected on the way.
    fn logical_lines(&mut self) -> Result<Vec<Logical>, Broken> {
        let mut lines = Vec::new();
        let mut current: Option<Logical> = None;
        let mut depth = 0usize;
        let mut line_start = true;
        loop {
            if line_start && depth == 0 && current.is_none() {
                let indent = self.indentation();
                match self.peek() {
                    None => break,
                    Some('\n' | '#') => {}
                    Some(_) => {
                        current = Some(Logical {
                            indent,
                            tokens: Vec::new(),
                        })
                    }
                }
            }
            line_start = false;
            let Some(c) = self.peek() else { break };
            let found = match c {
                ' ' | '\t' | '\x0c' => {
                    self.at += 1;
                    None
                }
                '#' => {
                    self.comment();
                    None
                }
                '\n' => {
                    self.at += 1;
                    self.line += 1;
                    line_start = true;
                    if depth == 0 {
                        lines.extend(current.take().filter(|logical| !logical.tokens.is_empty()));
                    }
                    None
                }
                '\\' if self.peek_at(1) == Some('\n') => {
                    self.at += 2;
                    self.line += 1;
                    None
                }
                _ => Some(self.code_token(c, &mut depth)?),
            };
            if let (Some(found), Some(logical)) = (found, current.as_mut()) {
                logical.tokens.push(found);
            }
        }
        if depth > 0 {
            return Err(Broken);
        }
        lines.extend(current.take().filter(|logical| !logical.tokens.is_empty()));
        Ok(lines)
    }
}

pub(crate) fn is_op(token: &Token, op: &str) -> bool {
    matches!(&token.kind, Kind::Op(found) if found == op)
}

/// The statements of a run of tokens, split at `;` outside brackets.
pub(crate) fn statements(tokens: &[Token]) -> Vec<&[Token]> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0usize, 0);
    for (index, token) in tokens.iter().enumerate() {
        match &token.kind {
            Kind::Op(op) if matches!(op.as_str(), "(" | "[" | "{") => depth += 1,
            Kind::Op(op) if matches!(op.as_str(), ")" | "]" | "}") => {
                depth = depth.saturating_sub(1)
            }
            Kind::Op(op) if op == ";" && depth == 0 => {
                out.push(&tokens[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    out.push(&tokens[start..]);
    out.into_iter()
        .filter(|statement| !statement.is_empty())
        .collect()
}

/// The first and last line of `statement` when it is a docstring: plain
/// string literals only, optionally in balanced parentheses.
fn docstring_lines(statement: &[Token]) -> Option<(usize, usize)> {
    let open = statement
        .iter()
        .take_while(|token| is_op(token, "("))
        .count();
    let close = statement
        .iter()
        .rev()
        .take_while(|token| is_op(token, ")"))
        .count();
    let strings = statement.get(open..statement.len().checked_sub(close)?)?;
    let plain = !strings.is_empty()
        && open == close
        && strings
            .iter()
            .all(|token| matches!(token.kind, Kind::Str { plain: true, .. }));
    plain.then(|| (statement[0].line, statement[statement.len() - 1].end_line))
}

/// Where a compound statement's header ends: its first `:` outside brackets.
fn header_colon(tokens: &[Token]) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        match &token.kind {
            Kind::Op(op) if matches!(op.as_str(), "(" | "[" | "{") => depth += 1,
            Kind::Op(op) if matches!(op.as_str(), ")" | "]" | "}") => {
                depth = depth.saturating_sub(1)
            }
            Kind::Op(op) if op == ":" && depth == 0 => return Some(index),
            _ => {}
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq)]
enum Block {
    Def,
    If,
    Loop,
    Try,
    Match,
    Other,
}

/// An open compound statement: its header's indent, the depth of the syntax
/// node it is, the depth of its body's statements, and the depth an `else`,
/// `except` handler's sibling or `finally` body takes after it.
#[derive(Clone, Copy)]
struct Open {
    indent: usize,
    kind: Block,
    node: usize,
    body: usize,
    after: usize,
}

/// The docstrings of `lines`, as `(owner depth, first line, last line)` in
/// source order.
fn docstrings(lines: &[Logical]) -> Vec<(usize, usize, usize)> {
    let mut found = Vec::new();
    let mut stack: Vec<Open> = Vec::new();
    let mut owner: Option<usize> = Some(0); // the module owns the first statement
    for logical in lines {
        let mut sibling = None;
        while stack
            .last()
            .is_some_and(|open| open.indent >= logical.indent)
        {
            let open = stack.pop();
            if open.is_some_and(|open| open.indent == logical.indent) {
                sibling = open;
            }
        }
        let parent = stack.last().copied();
        let base = parent.map_or(1, |open| open.body);
        let tokens = &logical.tokens;
        if let Some(depth) = owner.take()
            && let Some(lines) = statements(tokens)
                .first()
                .and_then(|first| docstring_lines(first))
        {
            found.push((depth, lines.0, lines.1));
        }
        let first = tokens.first();
        let keyword = match first.map(|token| &token.kind) {
            Some(Kind::Name(name)) if name == "async" => {
                match tokens.get(1).map(|token| &token.kind) {
                    Some(Kind::Name(next)) => next.as_str(),
                    _ => "",
                }
            }
            Some(Kind::Name(name)) => name.as_str(),
            _ => "",
        };
        let in_match = parent.is_some_and(|open| open.kind == Block::Match);
        let opened = match keyword {
            "def" | "class" => Some((Block::Def, base, base + 1, base + 1)),
            "if" | "while" | "for" | "with" => {
                let kind = if keyword == "if" {
                    Block::If
                } else if keyword == "with" {
                    Block::Other
                } else {
                    Block::Loop
                };
                Some((kind, base, base + 1, base + 1))
            }
            "try" => Some((Block::Try, base, base + 1, base)),
            "elif" => sibling.map(|open| (Block::If, open.node + 1, open.node + 2, open.node + 2)),
            // A try's `after` is the try's own depth; its clauses' bodies sit one deeper.
            "else" | "finally" => sibling.map(|open| match open.kind {
                Block::Try => (Block::Try, open.node, open.after + 1, open.after),
                kind => (kind, open.node, open.after, open.after),
            }),
            "except" => {
                sibling.map(|open| (Block::Try, open.after + 1, open.after + 2, open.after))
            }
            "case" if in_match => Some((Block::Other, base, base + 1, base + 1)),
            "match"
                if tokens.len() > 2
                    && is_op(&tokens[tokens.len() - 1], ":")
                    && !tokens
                        .get(1)
                        .is_some_and(|token| is_op(token, "=") || is_op(token, ".")) =>
            {
                Some((Block::Match, base, base + 1, base + 1))
            }
            _ => None,
        };
        let Some((kind, node, body, after)) = opened else {
            continue;
        };
        if !is_op(&tokens[tokens.len() - 1], ":") && header_colon(tokens).is_none() {
            continue;
        }
        stack.push(Open {
            indent: logical.indent,
            kind,
            node,
            body,
            after,
        });
        if keyword == "def" || keyword == "class" {
            let colon = header_colon(tokens).unwrap_or(tokens.len() - 1);
            match statements(&tokens[colon + 1..]).first() {
                Some(inline) => {
                    if let Some(lines) = docstring_lines(inline) {
                        found.push((node, lines.0, lines.1));
                    }
                }
                None => owner = Some(node),
            }
        }
    }
    found
}

/// Code tokens grouped by logical line, so a call can span physical
/// lines and comments. Each formatted replacement expression and format-spec
/// literal is a separate token stream. String spellings exclude the surrounding quotes.
pub(crate) fn token_lines(text: &str) -> Result<impl Iterator<Item = Vec<Token>>, String> {
    let mut lexer = lexer(text);
    let lines = lexer
        .logical_lines()
        .map_err(|_| format!("line {}: does not tokenize", lexer.line))?;
    Ok(lines
        .into_iter()
        .map(|logical| logical.tokens)
        .chain(lexer.expressions))
}

/// As in `token_lines`, plus the first token of an actual docstring in
/// the first statement. An inline suite can share its line with defaults
/// or base classes, which are ordinary executable expressions.
pub(crate) fn tokens_with_docs(
    text: &str,
) -> Result<impl Iterator<Item = (Vec<Token>, Option<usize>)>, String> {
    let mut lexer = lexer(text);
    let lines = lexer
        .logical_lines()
        .map_err(|_| format!("line {}: does not tokenize", lexer.line))?;
    let docs = docstrings(&lines);
    Ok(lines
        .into_iter()
        .map(move |line| {
            let doc = docs.iter().any(|&(_, start, end)| {
                line.tokens.iter().any(|t| (start..=end).contains(&t.line))
            });
            let start = doc.then(|| {
                let first = statements(&line.tokens).into_iter().next().unwrap_or(&[]);
                header_colon(first).map_or(0, |colon| colon + 1)
            });
            (line.tokens, start)
        })
        .chain(lexer.expressions.into_iter().map(|tokens| (tokens, None))))
}

fn lexer(text: &str) -> Lexer {
    Lexer {
        chars: text.chars().collect(),
        at: 0,
        line: 1,
        comments: Vec::new(),
        strings: Vec::new(),
        fields: 0,
        expressions: Vec::new(),
    }
}

/// `(line, text)` of every comment of the module `text`, then of every line
/// of its docstrings; the comments read before a tokenizer error alone when
/// the module does not tokenize.
pub fn comments_and_docstrings(text: &str) -> Vec<(usize, String)> {
    let mut lexer = lexer(text);
    let logical = lexer.logical_lines();
    let mut out: Vec<(usize, String)> = lexer
        .comments
        .iter()
        .map(|(line, start, end)| (*line, lexer.chars[*start..*end].iter().collect()))
        .collect();
    let Ok(logical) = logical else { return out };
    let mut owned = docstrings(&logical);
    owned.sort_by_key(|(depth, ..)| *depth);
    let lines = crate::text::splitlines(text);
    for (_, first, last) in owned {
        for number in first..=last {
            if let Some(line) = lines.get(number - 1) {
                out.push((number, (*line).to_owned()));
            }
        }
    }
    out
}

/// The comments and string contents of the source `text`, one span per
/// line, in source order; an error when it does not tokenize.
pub fn spans(text: &str) -> Result<Vec<Span<'_>>, String> {
    let mut lexer = lexer(text);
    if lexer.logical_lines().is_err() {
        return Err(format!("line {}: does not tokenize", lexer.line));
    }
    let bytes: Vec<usize> = text
        .char_indices()
        .map(|(at, _)| at)
        .chain([text.len()])
        .collect();
    let mut found = Vec::new();
    for (line, start, end) in lexer.comments {
        let (start, end) = (bytes[start], bytes[end]);
        let marker = start + 1;
        let comment = &text[marker..end];
        found.push(Span {
            offset: marker,
            line,
            class: Class::Comment,
            text: comment.strip_suffix('\r').unwrap_or(comment),
            own_line: opens_line(text, start),
        });
    }
    for (line, start, end) in lexer.strings {
        let (start, end) = (bytes[start], bytes[end]);
        found.extend(split_lines(
            text,
            start,
            line,
            Class::Str,
            &text[start..end],
        ));
    }
    found.sort_by_key(|span| span.offset);
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::{Class, Kind, comments_and_docstrings, spans, token_lines};

    fn lines_of(text: &str) -> Vec<usize> {
        comments_and_docstrings(text)
            .into_iter()
            .map(|(line, _)| line)
            .collect()
    }

    #[test]
    fn comments_skip_strings_and_docstrings_follow_their_owners() {
        let text = "\"\"\"Module\ndoc.\"\"\"\nx = '# not'  # one\nclass A:\n    '''A.'''\n    def f(self):\n        \"f\" \"g\"\n        return f\"{x['#']:>{w}}\"  # two\nif x:\n    def g(): ('g')\nelif y:\n    def h():\n        b'not'\n";
        let found = comments_and_docstrings(text);
        assert_eq!(found[0], (3, "# one".to_owned()));
        assert_eq!(found[1], (8, "# two".to_owned()));
        assert_eq!(lines_of(text), [3, 8, 1, 2, 5, 7, 10]);
    }

    #[test]
    fn strings_come_out_whole_and_fields_inside_them_once() {
        let text = "x = f\"docs/{name['k']}.md\"  # see tools/certify.py\ny = '''one\ntwo'''\n";
        let found: Vec<(usize, Class, &str)> = spans(text)
            .unwrap_or_else(|error| panic!("{error}"))
            .into_iter()
            .map(|span| (span.line, span.class, span.text))
            .collect();
        assert_eq!(
            found,
            [
                (1, Class::Str, "docs/{name['k']}.md"),
                (1, Class::Comment, " see tools/certify.py"),
                (2, Class::Str, "one"),
                (3, Class::Str, "two"),
            ]
        );
        assert!(spans("x = 'open\n").is_err());
    }

    #[test]
    fn an_unterminated_string_keeps_the_comments_before_it() {
        assert_eq!(lines_of("# a\n'''doc'''\nx = 'open\n# b\n"), [1]);
    }

    #[test]
    fn statements_that_are_not_docstrings() {
        assert_eq!(
            lines_of("f'doc'\ndef f():\n    'a'.strip()\n"),
            Vec::<usize>::new()
        );
        assert_eq!(
            lines_of("def f():\n    # c\n    ('a'\n     'b')\n"),
            [2, 3, 4]
        );
    }

    #[test]
    fn format_spec_literals_remain_visible_to_launch_checks() {
        let spellings: Vec<String> = token_lines("msg = f\"git init -q {path:--path}\"\n")
            .unwrap_or_else(|error| panic!("{error}"))
            .flat_map(|tokens| tokens.into_iter())
            .filter_map(|token| match token.kind {
                Kind::Str { spelling, .. } => Some(spelling),
                _ => None,
            })
            .collect();
        assert!(spellings.contains(&"git init -q {}".to_owned()));
        assert!(spellings.contains(&"--path".to_owned()));
    }
}
