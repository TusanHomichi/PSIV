//! Markdown as the checks read it: fenced blocks, headings and their GitHub
//! anchors, inline code and inline links.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use fancy_regex::Regex;

use crate::regex::{compile, find_all};
use crate::text::blank;

/// An inline `[text](target)` link; the target may hold one level of
/// balanced parentheses.
static LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| compile(r"\[[^\]]*\]\((?P<target>[^()]*(?:\([^()]*\)[^()]*)*)\)"));

/// One line of a Markdown file, read with its fenced block.
#[derive(Debug, Clone)]
pub struct Fenced<'a> {
    /// The line's 0-based index.
    pub index: usize,
    pub text: &'a str,
    /// The info string of the fenced block the line belongs to, trimmed;
    /// None outside a fenced block.
    pub info: Option<&'a str>,
    /// Whether the line opens or closes its block, so no content is read
    /// off a delimiter.
    pub delimiter: bool,
}

/// Up to three leading spaces stripped: the indent a fence or heading may have.
fn after_indent(text: &str) -> Option<&str> {
    let spaces = text.len() - text.trim_start_matches(' ').len();
    (spaces <= 3).then(|| &text[spaces..])
}

/// The fence a line opens, as `(character, length, info string)`; a backtick
/// fence's info string may not hold a backtick.
fn fence_open(text: &str) -> Option<(char, usize, &str)> {
    let body = after_indent(text)?;
    let mark = body.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let length = body.len() - body.trim_start_matches(mark).len();
    let info = &body[length..];
    (length >= 3 && !(mark == '`' && info.contains('`'))).then_some((mark, length, info))
}

/// Whether `text` closes a fence of `length` or more `mark` characters.
fn fence_close(text: &str, mark: char, length: usize) -> bool {
    after_indent(text).is_some_and(|body| {
        let run = body.len() - body.trim_start_matches(mark).len();
        run / mark.len_utf8() >= length && body[run..].trim_matches([' ', '\t']).is_empty()
    })
}

/// Every line with the fenced block it belongs to.
pub fn fenced_lines<'a>(lines: &[&'a str]) -> Vec<Fenced<'a>> {
    let mut fence: Option<(char, usize, &'a str)> = None;
    let mut out = Vec::with_capacity(lines.len());
    for (index, text) in lines.iter().copied().enumerate() {
        let (info, delimiter) = match fence {
            None => match fence_open(text) {
                Some((mark, length, info)) => {
                    let info = info.trim();
                    fence = Some((mark, length, info));
                    (Some(info), true)
                }
                None => (None, false),
            },
            Some((mark, length, info)) => {
                if fence_close(text, mark, length) {
                    fence = None;
                    (Some(info), true)
                } else {
                    (Some(info), false)
                }
            }
        };
        out.push(Fenced {
            index,
            text,
            info,
            delimiter,
        });
    }
    out
}

/// The language an info string names, lowercase; empty for a bare block.
pub fn fence_language(info: &str) -> String {
    info.split_whitespace().next().unwrap_or("").to_lowercase()
}

/// A heading line's level and text, trailing blanks dropped: up to three
/// spaces, one to six `#`, then a blank or the line's end.
pub fn heading(text: &str) -> Option<(usize, &str)> {
    let body = after_indent(text)?;
    let hashes = body.len() - body.trim_start_matches('#').len();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &body[hashes..];
    if rest.trim_matches([' ', '\t']).is_empty() {
        return Some((hashes, ""));
    }
    rest.starts_with([' ', '\t'])
        .then(|| (hashes, rest.trim_matches([' ', '\t'])))
}

/// A heading's text without its closing `#` sequence.
fn without_closing_hashes(text: &str) -> &str {
    let trimmed = text.trim_end_matches([' ', '\t']);
    let unhashed = trimmed.trim_end_matches('#');
    if unhashed.len() == trimmed.len() || !unhashed.ends_with([' ', '\t']) {
        return text;
    }
    unhashed.trim_end_matches([' ', '\t'])
}

/// GitHub's anchor slug for one heading's rendered text: lowercase, every
/// character but letters, digits, spaces, hyphens and underscores dropped,
/// spaces turned into hyphens.
pub fn slugify(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

/// Every anchor a file's headings define, a repeated slug numbered `-1`,
/// `-2`, ... in document order.
pub fn heading_slugs(lines: &[&str]) -> HashSet<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut slugs = HashSet::new();
    for line in fenced_lines(lines) {
        if line.info.is_some() {
            continue;
        }
        let Some((_, text)) = heading(line.text) else {
            continue;
        };
        let slug = slugify(without_closing_hashes(text));
        if slug.is_empty() {
            continue;
        }
        let slug = match seen.get_mut(&slug) {
            Some(count) => {
                *count += 1;
                format!("{slug}-{count}")
            }
            None => {
                seen.insert(slug.clone(), 0);
                slug
            }
        };
        slugs.insert(slug);
    }
    slugs
}

/// `text` with every code span blanked out, so its content is not read. A
/// span opens with a run of backticks and closes at the next run of as many,
/// after at least one character; a shorter opening is tried when the whole
/// run finds no close.
pub fn strip_inline_code(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut start = 0;
    while start < bytes.len() {
        if bytes[start] != b'`' {
            start += 1;
            continue;
        }
        let run = bytes[start..]
            .iter()
            .take_while(|byte| **byte == b'`')
            .count();
        let span = (1..=run).rev().find_map(|ticks| {
            let body = start + ticks;
            let first = text[body..].chars().next()?;
            let search = body + first.len_utf8();
            let close = "`".repeat(ticks);
            text[search..].find(&close).map(|at| search + at + ticks)
        });
        match span {
            Some(end) => {
                out.push_str(&text[copied..start]);
                out.push_str(&blank(&text[start..end]));
                copied = end;
                start = end;
            }
            None => start += 1,
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// The raw targets of every inline `[text](target)` link on one line.
pub fn link_targets(text: &str) -> Vec<&str> {
    find_all(&LINK_RE, text)
        .into_iter()
        .map(|found| {
            let target = &found.as_str()[found.as_str().find("](").map_or(0, |at| at + 2)..];
            &target[..target.len() - 1]
        })
        .collect()
}

/// `text` with each inline link cut to its text, `[text` (the target and
/// the closing bracket dropped), so a link target is not read as prose.
pub fn without_link_targets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for found in find_all(&LINK_RE, text) {
        out.push_str(&text[copied..found.start()]);
        let link = found.as_str();
        out.push_str(link.split("](").next().unwrap_or(link));
        copied = found.end();
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_and_their_slugs() {
        assert_eq!(heading("## Notes ##  "), Some((2, "Notes ##")));
        assert_eq!(heading("####### seven"), None);
        assert_eq!(heading("#tag"), None);
        assert_eq!(heading("    # code"), None);
        assert_eq!(heading("#"), Some((1, "")));
        let slugs = heading_slugs(&[
            "# Notes",
            "## Notes",
            "```",
            "# Notes",
            "```",
            "## Notes ##",
            "## 2. How a shop opens",
        ]);
        let expected: HashSet<String> = ["notes", "notes-1", "notes-2", "2-how-a-shop-opens"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(slugs, expected);
    }

    #[test]
    fn fences_open_and_close_like_commonmark() {
        let lines = fenced_lines(&["~~~~ yaml", "a", "~~~", "b", "~~~~~", "``` x`y", "c"]);
        let info: Vec<Option<&str>> = lines.iter().map(|line| line.info).collect();
        assert_eq!(
            info,
            [
                Some("yaml"),
                Some("yaml"),
                Some("yaml"),
                Some("yaml"),
                Some("yaml"),
                None,
                None
            ]
        );
        assert!(lines[4].delimiter && !lines[2].delimiter);
    }

    #[test]
    fn inline_code_is_blanked() {
        assert_eq!(
            strip_inline_code("a `[x](y)` b"),
            format!("a {} b", " ".repeat(8))
        );
        assert_eq!(strip_inline_code("``a``b`"), "     b`");
        assert_eq!(strip_inline_code("`a``b`"), " ".repeat(6));
        assert_eq!(strip_inline_code("``"), "``");
    }

    #[test]
    fn link_targets_and_their_removal() {
        assert_eq!(
            link_targets("[a](b.md#c) and [d](e (f))"),
            ["b.md#c", "e (f)"]
        );
        assert_eq!(without_link_targets("see [a](b.md) now"), "see [a now");
    }
}
