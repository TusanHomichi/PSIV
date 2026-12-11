//! What in free text names a repository path, read as a token grammar.
//!
//! A *token* is a maximal run of path characters (word characters, `.`,
//! `/` and `-`) that a template may continue: a glob (`*`, a `?` inside the
//! token), a placeholder (`$NAME`, `%s`) or a bracketed one (`{name}`,
//! `<tool>`, `[x]`, `$(cmd)`) closed before the next blank. A trailing `.`
//! or `/` is punctuation. The token then reads as:
//!
//! - a climbing path, `../x`;
//! - a repository path, under one of `PATH_PREFIXES`, and a range of
//!   siblings (`a/03_A.md..11_B.md`) at both ends;
//! - a Godot resource, `res://x`, under `godot/`;
//! - a bare file name ending in a checked suffix, or a hyphenated dotfile
//!   (`.godot-version`).
//!
//! A template or a trailing `-` reads back to the whole file name before
//! it, when that is one (`x.rs*`, `docs/a.md?plain=1`, `docs/a.md-`): for a
//! bare name its checked suffix or dotfile shape, for a path a letter-led
//! extension on its last name. Otherwise a path's template is checked up to
//! its last whole directory (`rust/kit-*` is `rust`), and a trailing `-` is
//! part of the name as written (`rust/kit-`).
//!
//! Not a token: one led by `$` or `~` (a variable's or a home path), `/` (an
//! absolute path or a URL's host) or `...` (an elided path). A `#anchor`
//! may follow a path; a quoted section name may follow a Markdown path
//! (`quoted_heading`).

use crate::text::is_word;

use super::{Kind, PATH_PREFIXES};

/// The suffixes a bare file name is read by.
const BARE_SUFFIXES: [&str; 5] = [".md", ".gd", ".rs", ".py", ".toml"];

fn is_path_char(c: char) -> bool {
    is_word(c) || matches!(c, '.' | '/' | '-')
}

/// A template's opening bracket and its closer.
fn closer(open: char) -> Option<char> {
    match open {
        '{' => Some('}'),
        '<' => Some('>'),
        '[' => Some(']'),
        _ => None,
    }
}

/// A reference one token makes.
#[derive(Debug, Clone, PartialEq)]
pub struct Found<'t> {
    /// Byte offset of the token in the text.
    pub at: usize,
    pub kind: Kind,
    /// The token as written, punctuation trimmed.
    pub token: &'t str,
    /// Byte offset just past `token` in the text.
    pub end: usize,
    /// The paths to check: one, or both ends of a range.
    pub paths: Vec<String>,
    pub anchor: Option<&'t str>,
}

/// The end of the bracketed template opening at byte `at` (on `open`): just
/// past its closer, which comes before the next blank.
fn bracket_end(text: &str, at: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (offset, c) in text[at..].char_indices() {
        if c.is_whitespace() {
            return None;
        }
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(at + offset + c.len_utf8());
            }
        }
    }
    None
}

/// The end of the token starting at byte `start`, and whether a template
/// continues it.
fn token_end(text: &str, start: usize) -> (usize, bool) {
    let mut at = start;
    let mut template = false;
    while let Some(c) = text[at..].chars().next() {
        let next = text[at + c.len_utf8()..].chars().next();
        let continues = next.is_some_and(|n| is_path_char(n) || "*{<[$%".contains(n));
        if is_path_char(c) || (at == start && matches!(c, '$' | '~')) {
            at += c.len_utf8();
            continue;
        }
        if at > start && c == '*' {
            template = true;
            at += 1;
            continue;
        }
        if at > start && matches!(c, '?' | '%' | '$') && continues {
            template = true;
            at += 1;
            continue;
        }
        let bracket = if c == '$' && next == Some('(') {
            bracket_end(text, at + 1, '(', ')')
        } else {
            closer(c).and_then(|close| bracket_end(text, at, c, close))
        };
        match bracket {
            Some(end) if at > start => {
                template = true;
                at = end;
            }
            _ => break,
        }
    }
    (at, template)
}

/// The text before the first template character of a token.
fn before_template(token: &str) -> &str {
    let cut = token
        .find(['*', '?', '%', '$', '{', '<', '['])
        .unwrap_or(token.len());
    &token[..cut]
}

/// A templated path checked up to its last whole directory; None when no
/// directory precedes the template.
fn template_dir(token: &str) -> Option<&str> {
    before_template(token)
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .filter(|dir| !dir.is_empty())
}

/// What a token checks, `whole` telling a whole file name: with a template,
/// the whole file name before it, else its last whole directory (None when
/// there is none); without one, the whole file name before a trailing `-`,
/// else the token as written.
fn checked(token: &str, template: bool, whole: fn(&str) -> bool) -> Option<&str> {
    if template {
        let head = before_template(token).trim_end_matches(['.', '-']);
        return if whole(head) {
            Some(head)
        } else {
            template_dir(token)
        };
    }
    let head = token.trim_end_matches('-');
    Some(if head.len() < token.len() && whole(head) {
        head
    } else {
        token
    })
}

/// The paths a range spells: `a/03_A.md..11_B.md` is `a/03_A.md` and
/// `a/11_B.md`; a `..` before a `/` climbs and splits nothing.
fn range_paths(path: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut at = 0;
    while let Some(found) = path[at..].find("..") {
        let dots = at + found;
        if path[dots + 2..].starts_with('/') {
            at = dots + 2;
            continue;
        }
        pieces.push(&path[start..dots]);
        start = dots + 2;
        at = start;
    }
    pieces.push(&path[start..]);
    let first = pieces[0];
    let dir = first.rsplit_once('/').map_or(first, |(dir, _)| dir);
    let mut paths = vec![first.to_owned()];
    paths.extend(pieces[1..].iter().map(|last| format!("{dir}/{last}")));
    paths
}

/// Whether `token` is under one of the repository's top-level directories.
fn under_prefix(token: &str) -> bool {
    PATH_PREFIXES.iter().any(|prefix| {
        token
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/') && rest.len() > 1)
    })
}

/// Whether `token` is a hyphenated dotfile name: `.`, a lower-case letter,
/// word characters, then one or more `-word` parts.
fn is_dotfile(token: &str) -> bool {
    let Some(rest) = token.strip_prefix('.') else {
        return false;
    };
    let mut parts = rest.split('-');
    let first = parts.next().unwrap_or_default();
    let mut rest = parts.peekable();
    first.starts_with(|c: char| c.is_ascii_lowercase())
        && first.chars().all(is_word)
        && rest.peek().is_some()
        && rest.all(|part| !part.is_empty() && part.chars().all(is_word))
}

/// Whether `token` is a bare file name: a checked suffix after a name.
fn is_bare(token: &str) -> bool {
    let name = token.rsplit('/').next().unwrap_or(token);
    BARE_SUFFIXES
        .iter()
        .any(|suffix| name.len() > suffix.len() && name.ends_with(suffix))
}

/// Whether `token` reads as a bare file name or a dotfile.
fn is_bare_or_dotfile(token: &str) -> bool {
    is_bare(token) || is_dotfile(token)
}

/// Whether the path `token` ends in a whole file name: a name, then an
/// extension that starts with a letter (`gone.tscn`, not `kit-` or
/// `godot-4.7`).
fn is_file(token: &str) -> bool {
    let name = token.rsplit('/').next().unwrap_or(token);
    name.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.trim_start_matches('.').is_empty()
            && extension.starts_with(|c: char| c.is_ascii_alphabetic())
            && extension.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

/// A `#anchor` opening `text`: `[\w-]+` after the `#`.
fn anchor(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('#')?;
    let length = rest
        .char_indices()
        .find(|(_, c)| !(is_word(*c) || *c == '-'))
        .map_or(rest.len(), |(at, _)| at);
    (length > 0).then(|| &rest[..length])
}

/// What one token names, if anything.
fn classify<'t>(text: &'t str, at: usize, end: usize, template: bool) -> Option<Found<'t>> {
    let raw = &text[at..end];
    let resource = raw.starts_with("//")
        && text[..at].ends_with("res:")
        && !text[..at - "res:".len()]
            .chars()
            .next_back()
            .is_some_and(is_word);
    let mut token = raw.trim_end_matches(['.', '/']);
    let anchor = if token.len() == raw.len() && !template && !token.ends_with('-') {
        anchor(&text[end..])
    } else {
        None
    };
    if resource {
        let path = token.get(2..).unwrap_or_default();
        let path = checked(path, template, is_file)?.trim_end_matches('/');
        return (!path.is_empty()).then(|| Found {
            at,
            kind: Kind::Root,
            token: &text[at - "res:".len()..at + token.len()],
            end: at + token.len(),
            paths: vec![format!("godot/{path}")],
            anchor: None,
        });
    }
    if token.starts_with(['$', '~', '/']) || token.starts_with("...") {
        return None;
    }
    token = token.trim_start_matches('-');
    while let Some(rest) = token.strip_prefix("./") {
        token = rest;
    }
    let end = token.as_ptr() as usize - text.as_ptr() as usize + token.len();
    let found = |kind, paths| {
        Some(Found {
            at,
            kind,
            token,
            end,
            paths,
            anchor,
        })
    };
    if token.starts_with("../") {
        let path = checked(token, template, is_file)?;
        let climbed = path.trim_start_matches("../");
        return if climbed.is_empty() || climbed.chars().all(|c| c == '.' || c == '/') {
            None
        } else {
            found(Kind::Parent, vec![path.to_owned()])
        };
    }
    if under_prefix(token) {
        let path = checked(token, template, is_file)?;
        let paths = if template {
            vec![path.to_owned()]
        } else {
            range_paths(path)
        };
        return found(Kind::Path, paths);
    }
    // A bare name reads only to the whole name before its template: it has
    // no directory to fall back to.
    let name = if template {
        Some(before_template(token).trim_end_matches(['.', '-']))
    } else {
        checked(token, false, is_bare_or_dotfile)
    };
    let name = name.filter(|name| is_bare_or_dotfile(name))?;
    found(Kind::Bare, vec![name.to_owned()])
}

/// Every reference `text` makes, in order.
pub fn references(text: &str) -> Vec<Found<'_>> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if !(is_path_char(c) || matches!(c, '$' | '~')) {
            at += c.len_utf8();
            continue;
        }
        let (end, template) = token_end(text, at);
        found.extend(classify(text, at, end, template));
        at = end.max(at + c.len_utf8());
    }
    found
}

/// The quoted section name after a Markdown path that ends at byte `end`:
/// an optional backtick, `'s` and `,`, one space, an optional `§`, then two
/// to eighty characters in double quotes, which JSON may escape.
pub fn quoted_heading(text: &str, end: usize) -> Option<&str> {
    let mut rest = &text[end..];
    for optional in ["`", "'s", ","] {
        rest = rest.strip_prefix(optional).unwrap_or(rest);
    }
    rest = rest.strip_prefix(' ')?;
    if let Some(after) = rest.strip_prefix('§') {
        rest = after.strip_prefix(' ').unwrap_or(after);
    }
    rest = rest.strip_prefix('\\').unwrap_or(rest);
    rest = rest.strip_prefix('"')?;
    let length = rest.find(['"', '\\'])?;
    let heading = &rest[..length];
    let after = &rest[length..];
    let closes = after.starts_with('"') || after.starts_with("\\\"");
    (closes && (2..=80).contains(&heading.chars().count())).then_some(heading)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Vec<(Kind, Vec<String>, Option<&str>)> {
        references(text)
            .into_iter()
            .map(|found| (found.kind, found.paths, found.anchor))
            .collect()
    }

    fn one(kind: Kind, path: &str) -> (Kind, Vec<String>, Option<&'static str>) {
        (kind, vec![path.to_owned()], None)
    }

    #[test]
    fn a_glob_or_name_prefix_is_checked_to_its_directory() {
        assert_eq!(
            read("The kit crates live in `rust/kit-*`; see rust/kit-* and rust/kit-."),
            [
                one(Kind::Path, "rust"),
                one(Kind::Path, "rust"),
                one(Kind::Path, "rust/kit-")
            ]
        );
        assert_eq!(
            read("tools/native/*.gd oracle/states/{name}.json tools/<tool>/run.sh docs/$X.md"),
            [
                one(Kind::Path, "tools/native"),
                one(Kind::Path, "oracle/states"),
                one(Kind::Path, "tools"),
                one(Kind::Path, "docs"),
            ]
        );
    }

    #[test]
    fn a_whole_file_name_before_a_template_or_dash_is_checked_as_written() {
        assert_eq!(
            read(
                "x.gd[1] y.rs* .z-version[1] docs/a.md?plain=1 docs/a.md- res://f.tscn?x ../b.md{x}"
            ),
            [
                one(Kind::Bare, "x.gd"),
                one(Kind::Bare, "y.rs"),
                one(Kind::Bare, ".z-version"),
                one(Kind::Path, "docs/a.md"),
                one(Kind::Path, "docs/a.md"),
                one(Kind::Root, "godot/f.tscn"),
                one(Kind::Parent, "../b.md"),
            ]
        );
        // A version is no extension, so its glob still reads to the directory.
        assert_eq!(read("tools/godot-4.7*"), [one(Kind::Path, "tools")]);
    }

    #[test]
    fn whole_tokens_or_nothing() {
        // A longer name that only starts like a file name names nothing.
        assert!(
            read("x.rs.bak foo.rs-like self.md_x /abs/docs/a.md ~/docs/a.md $ROOT/docs/a.md")
                .is_empty()
        );
        assert!(read(".../capture/gate_sample_fail.py https://host/docs/a.md").is_empty());
        // A bare name's template has no directory to fall back to.
        assert!(read(".x-y/* n.md/{a} src/*.rs").is_empty());
        assert_eq!(
            read("(docs/a.md#the-runner), ./tools/run.py. ../x/y.md --docs/b.md"),
            [
                (Kind::Path, vec!["docs/a.md".to_owned()], Some("the-runner")),
                one(Kind::Path, "tools/run.py"),
                one(Kind::Parent, "../x/y.md"),
                one(Kind::Path, "docs/b.md"),
            ]
        );
    }

    #[test]
    fn ranges_resources_bare_names_and_dotfiles() {
        assert_eq!(
            read("docs/scenes/03_A.md..11_B.md res://field.tscn res://ui/*.tscn"),
            [
                (
                    Kind::Path,
                    vec![
                        "docs/scenes/03_A.md".to_owned(),
                        "docs/scenes/11_B.md".to_owned()
                    ],
                    None
                ),
                one(Kind::Root, "godot/field.tscn"),
                one(Kind::Root, "godot/ui"),
            ]
        );
        assert_eq!(
            read("RUNNER_LOG.md, `.godot-version`. .godot-version-x. .gitignore"),
            [
                one(Kind::Bare, "RUNNER_LOG.md"),
                one(Kind::Bare, ".godot-version"),
                one(Kind::Bare, ".godot-version-x"),
            ]
        );
    }

    #[test]
    fn quoted_headings_follow_their_path() {
        let text =
            "`docs/a.md`'s, § \"Post-Rika crossing\" and b.md \\\"Escaped\\\" and c.md \"x\"";
        let headings: Vec<&str> = references(text)
            .iter()
            .filter_map(|found| quoted_heading(text, found.end))
            .collect();
        assert_eq!(headings, ["Post-Rika crossing", "Escaped"]);
    }
}
