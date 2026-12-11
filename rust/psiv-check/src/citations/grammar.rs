//! The citation grammar, read off one line of free text.
//!
//! A citation opens with `ps4.asm:` (the full form) or with a `:` at the
//! line's start or after whitespace, a backtick, `(`, `,` or `;` (the compact
//! form). Its *token* runs from the digit after the colon to the next
//! whitespace, backtick, `)`, `,`, `;`, quote, `]` or `}`, and must be a
//! well-formed list: `item("/"item)*`, then an optional `+` and an optional
//! full stop (or grep's colon, after the full form), where an item is a line
//! or a range `N-M`, `N–M` (en dash) or `N..M`.
//!
//! The *citation* is the token's first item, read when nothing that would
//! extend it follows: no word character, no range sign before a digit, and,
//! in the compact form, no further colon. A bare offset may continue it
//! (`continuation`); a list item with a tail the grammar does not read is a
//! malformed continuation (`malformed_continuation`).

use crate::text::is_word;

/// A range's separator at the start of `text`: its byte length.
fn range_sign(text: &str) -> Option<usize> {
    ["-", "\u{2013}", ".."]
        .into_iter()
        .find(|sign| text.starts_with(sign))
        .map(str::len)
}

fn digit_count(text: &str) -> usize {
    text.bytes().take_while(u8::is_ascii_digit).count()
}

/// Whether `text` opens with a range sign then a digit.
fn range_then_digit(text: &str) -> bool {
    range_sign(text).is_some_and(|sign| text[sign..].starts_with(|c: char| c.is_ascii_digit()))
}

/// A line number as written; one too long to be a line reads past every file.
fn number(digits: &str) -> u128 {
    digits.parse().unwrap_or(u128::MAX)
}

/// An item at the start of `text`: `(first, last, byte length)`, when
/// nothing that would extend it follows (a word character, or a range sign
/// before a digit).
fn item(text: &str) -> Option<(u128, u128, usize)> {
    let first = digit_count(text);
    if first == 0 {
        return None;
    }
    let mut end = first;
    let mut last = &text[..first];
    if let Some(sign) = range_sign(&text[first..]) {
        let count = digit_count(&text[first + sign..]);
        if count > 0 {
            last = &text[first + sign..first + sign + count];
            end = first + sign + count;
        }
    }
    let rest = &text[end..];
    if rest.starts_with(is_word) || range_then_digit(rest) {
        return None;
    }
    Some((number(&text[..first]), number(last), end))
}

/// The characters that end a citation's token.
fn ends_token(c: char) -> bool {
    c.is_whitespace() || matches!(c, '`' | ')' | ',' | ';' | '"' | '\'' | ']' | '}')
}

/// The characters after which a compact `:N` opens.
fn opens_compact(c: char) -> bool {
    c.is_whitespace() || matches!(c, '`' | '(' | ',' | ';')
}

const FULL: &str = "ps4.asm:";

/// Where a citation opens on a line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opening {
    /// Byte offset of `ps4.asm:` or of the compact `:`.
    pub start: usize,
    /// Byte offset of the first digit.
    pub digits: usize,
    /// Whether it is the full form.
    pub full: bool,
}

/// The opening of a citation at byte `at` of `line`, if one is there. Any
/// numeral opens one (`char::is_numeric`, wider than the ASCII digits a line
/// number is read from), so a digit the grammar does not read, such as an
/// Arabic-Indic one, makes a token that fails rather than text passed over.
fn opening(line: &str, at: usize) -> Option<Opening> {
    let rest = &line[at..];
    if rest.starts_with(FULL) && rest[FULL.len()..].starts_with(char::is_numeric) {
        return Some(Opening {
            start: at,
            digits: at + FULL.len(),
            full: true,
        });
    }
    let compact = rest.starts_with(':')
        && rest[1..].starts_with(char::is_numeric)
        && line[..at].chars().next_back().is_none_or(opens_compact);
    compact.then_some(Opening {
        start: at,
        digits: at + 1,
        full: false,
    })
}

/// A citation token: its opening and its body, the text from the first
/// digit to the token's end.
#[derive(Debug)]
pub struct Token<'t> {
    pub opening: Opening,
    pub whole: &'t str,
    pub body: &'t str,
}

/// Every citation token on `line`, left to right.
pub fn tokens(line: &str) -> Vec<Token<'_>> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < line.len() {
        let Some(opening) = opening(line, at) else {
            at += line[at..].chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let end = line[opening.digits..]
            .find(ends_token)
            .map_or(line.len(), |length| opening.digits + length);
        found.push(Token {
            opening,
            whole: &line[opening.start..end],
            body: &line[opening.digits..end],
        });
        at = end;
    }
    found
}

impl Token<'_> {
    /// Whether the token is a whole list the grammar reads.
    pub fn well_formed(&self) -> bool {
        let mut rest = self.body;
        loop {
            let first = digit_count(rest);
            if first == 0 {
                return false;
            }
            rest = &rest[first..];
            if range_then_digit(rest) {
                let sign = range_sign(rest).unwrap_or(0);
                rest = &rest[sign + digit_count(&rest[sign..])..];
            }
            match rest.strip_prefix('/') {
                Some(more) => rest = more,
                None => break,
            }
        }
        let rest = rest.strip_prefix('+').unwrap_or(rest);
        let tails: &[&str] = if self.opening.full {
            &["", ".", ":"]
        } else {
            &["", "."]
        };
        tails.contains(&rest)
    }
}

/// A citation: the first item of an opening, the line or range it names,
/// and where it ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Citation {
    pub opening: Opening,
    pub first: u128,
    pub last: u128,
    pub end: usize,
}

/// Every citation on `line`, left to right.
pub fn citations(line: &str) -> Vec<Citation> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < line.len() {
        let read = opening(line, at).and_then(|opening| {
            let (first, last, length) = item(&line[opening.digits..])?;
            let end = opening.digits + length;
            let colon_after = line[end..].starts_with(':');
            (opening.full || !colon_after).then_some(Citation {
                opening,
                first,
                last,
                end,
            })
        });
        match read {
            Some(citation) => {
                at = citation.end;
                found.push(citation);
            }
            None => at += line[at..].chars().next().map_or(1, char::len_utf8),
        }
    }
    found
}

/// `text` without its leading whitespace.
fn skip_space(text: &str) -> &str {
    text.trim_start_matches(char::is_whitespace)
}

/// `text` without one leading backtick, if it has one.
fn skip_tick(text: &str) -> &str {
    text.strip_prefix('`').unwrap_or(text)
}

/// Whether a run of three digits opens `text`.
fn three_digits(text: &str) -> bool {
    digit_count(text) >= 3
}

/// The list separators before a continuation at the start of `text`, in the
/// order they are tried: tight against the list (`,` or `/` then a digit),
/// then loose (backticks and spaces around the `,` or `/`) before a number
/// of three digits or more. Each is the text after it.
fn continuation_separators(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    if let Some(after) = text.strip_prefix([',', '/']) {
        found.push(after);
    }
    let loose = skip_space(skip_tick(text));
    if let Some(after) = loose.strip_prefix([',', '/']) {
        let after = skip_tick(skip_space(after));
        if three_digits(after) {
            found.push(after);
        }
    }
    found
}

/// Whether a continuation that ends where `rest` starts ends its list item:
/// a quote or backtick, a list or bracket close after any spaces, the line's
/// end after an optional full stop, or a full stop then a space.
fn ends_item(rest: &str) -> bool {
    let unspaced = skip_space(rest);
    rest.starts_with(['`', '"', '\''])
        || unspaced.starts_with([',', '/', ';', ')', ']', '}'])
        || skip_space(rest.strip_prefix('.').unwrap_or(rest)).is_empty()
        || rest
            .strip_prefix('.')
            .is_some_and(|after| after.starts_with(char::is_whitespace))
}

/// A bare offset continuing a citation's list from byte `at` of `line`:
/// `(first, last, end)`.
pub fn continuation(line: &str, at: usize) -> Option<(u128, u128, usize)> {
    let text = &line[at..];
    continuation_separators(text).into_iter().find_map(|after| {
        let (first, last, length) = item(after)?;
        let rest = &after[length..];
        if rest.starts_with(':') || !ends_item(rest) {
            return None;
        }
        let end = line.len() - rest.len();
        Some((first, last, end))
    })
}

/// The separators before a malformed continuation at the start of `text`,
/// in the order they are tried; each is the text after it.
fn malformed_separators(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    if let Some(after) = text.strip_prefix(',') {
        found.push(after);
    }
    let loose = [
        skip_space(skip_tick(text)).strip_prefix(','),
        text.strip_prefix('`')
            .and_then(|after| skip_space(after).strip_prefix('/')),
        text.starts_with(char::is_whitespace)
            .then(|| skip_space(text).strip_prefix('/'))
            .flatten(),
        text.strip_prefix('/')
            .filter(|after| after.starts_with(|c: char| c.is_whitespace() || c == '`')),
    ];
    for after in loose.into_iter().flatten() {
        let after = skip_tick(skip_space(after));
        if three_digits(after) {
            found.push(after);
        }
    }
    found
}

/// A list item where a continuation would be at byte `at` of `line`, with a
/// tail the grammar does not read (`N,999oops`): its text.
pub fn malformed_continuation(line: &str, at: usize) -> Option<&str> {
    malformed_separators(&line[at..])
        .into_iter()
        .find_map(|after| {
            let count = digit_count(after);
            let tail = after[count..]
                .find(ends_token)
                .unwrap_or(after.len() - count);
            (count > 0 && tail > 0).then(|| &after[..count + tail])
        })
}

/// The ASCII identifier that ends at byte `end` of `line`, when it is a
/// whole word: it starts with a letter or `_`, and no word character, `.`
/// or `/` comes before it.
fn name_before(line: &str, end: usize) -> Option<&str> {
    let start = line[..end]
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_ascii_alphanumeric() || *c == '_')
        .last()
        .map(|(at, _)| at)?;
    let name = &line[start..end];
    let opens = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
    let after_text = line[..start]
        .chars()
        .next_back()
        .is_some_and(|c| is_word(c) || c == '.' || c == '/');
    (opens && !after_text).then_some(name)
}

/// `end` moved back over one backtick, if `line[..end]` ends with one.
fn back_tick(line: &str, end: usize) -> usize {
    end - usize::from(line[..end].ends_with('`'))
}

/// `end` moved back over the whitespace `line[..end]` ends with.
fn back_space(line: &str, end: usize) -> usize {
    line[..end].trim_end_matches(char::is_whitespace).len()
}

/// Where the disassembly's path before a full citation's colon starts:
/// `ps4.asm`, and the whole directories before it (`reference/ps4disasm/`).
fn head_start(line: &str, opening: Opening) -> usize {
    let mut start = opening.start;
    while line[..start].ends_with('/') {
        let slash = start - 1;
        let component = line[..slash]
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_word(*c) || matches!(c, '.' | '-'))
            .last()
            .map_or(slash, |(at, _)| at);
        if component == slash || !line[component..].starts_with(is_word) {
            break;
        }
        start = component;
    }
    start
}

/// The label named beside `citation` on `line`, the forms tried in order:
/// a label before it after an optional `,` or `;` (`` `Label`, ps4.asm:N ``),
/// a label before it opening a bracket (`Label (ps4.asm:N)`), and a label in
/// brackets after a full citation (`ps4.asm:N (Label)`). Backticks may wrap
/// the label and the citation; a citation may carry the disassembly's path.
pub fn paired_label<'t>(line: &'t str, citation: &Citation) -> Option<&'t str> {
    let head = if citation.opening.full {
        head_start(line, citation.opening)
    } else {
        citation.opening.start
    };
    // `Label`, ps4.asm:N
    let mut end = back_space(line, back_tick(line, head));
    if line[..end].ends_with([',', ';']) {
        end -= 1;
    }
    if let Some(name) = name_before(line, back_tick(line, back_space(line, end))) {
        return Some(name);
    }
    // Label (ps4.asm:N)
    let end = back_space(line, back_tick(line, head));
    if line[..end].ends_with('(')
        && let Some(name) = name_before(line, back_tick(line, back_space(line, end - 1)))
    {
        return Some(name);
    }
    // ps4.asm:N (Label)
    if !citation.opening.full {
        return None;
    }
    let digits = &line[citation.opening.digits..];
    let mut rest = &digits[digit_count(digits)..];
    if let Some(sign) = range_sign(rest)
        && digit_count(&rest[sign..]) > 0
    {
        rest = &rest[sign + digit_count(&rest[sign..])..];
    }
    let rest = skip_space(skip_tick(rest)).strip_prefix('(')?;
    let rest = skip_tick(skip_space(rest));
    let length = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    let name = &rest[..length];
    let closes = skip_space(skip_tick(&rest[length..])).starts_with(')');
    (name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && closes).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` with `A` spelled as the disassembly's name and `@` as a colon,
    /// so this file holds no citation of its own.
    fn cite(text: &str) -> String {
        text.replace('A', &["ps4", "asm"].join("."))
            .replace('@', ":")
    }

    fn labels(text: &str) -> Vec<Option<String>> {
        let line = cite(text);
        citations(&line)
            .iter()
            .map(|citation| paired_label(&line, citation).map(str::to_owned))
            .collect()
    }

    #[test]
    fn a_path_before_the_disassembly_is_not_a_label() {
        assert_eq!(labels("my-dir/A@5"), [None]);
        assert_eq!(labels("foo.bar/A@6"), [None]);
        assert_eq!(labels("see reference/ps4disasm/A@5"), [Some("see".into())]);
        assert_eq!(
            labels("Foo (`reference/ps4disasm/A@9`); A@5 ( `Bar` )"),
            [Some("Foo".into()), Some("Bar".into())]
        );
    }

    #[test]
    fn a_numeral_the_grammar_does_not_read_is_a_bad_token() {
        let line = cite("A@\u{663} and ok A@5");
        let found: Vec<bool> = tokens(&line).iter().map(Token::well_formed).collect();
        assert_eq!(found, [false, true]);
        assert_eq!(citations(&line).len(), 1);
    }
}
