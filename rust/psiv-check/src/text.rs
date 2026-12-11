//! Text helpers that read a file and split it the way the checks always have.
//!
//! The checks report `path:line` positions. Those positions only stay put if
//! every line is split, every path normalized and every glob matched with the
//! same semantics, so each of those has one helper here: `str.splitlines`,
//! `bytes.splitlines`, universal-newline reading, POSIX `normpath`, `fnmatch`,
//! and percent-decoding. A byte offset stands in for a character offset
//! wherever only ASCII is compared, because the UTF-8 bytes of other
//! characters never equal an ASCII byte.

use std::fs;
use std::path::Path;

/// Whether `c` counts as whitespace for `str.isspace`: Unicode `White_Space`
/// plus the four ASCII separators U+001C to U+001F.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// Whether `c` is a word character for a regular expression's `\w`.
pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The lines of `text` the way `str.splitlines` splits it: at `\n`, `\r`,
/// `\r\n`, `\v`, `\f`, U+001C to U+001E, U+0085, U+2028 and U+2029, with no
/// final empty line after a trailing break.
pub fn splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let breaks = matches!(
            c,
            '\n' | '\r'
                | '\x0b'
                | '\x0c'
                | '\x1c'
                | '\x1d'
                | '\x1e'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if !breaks {
            continue;
        }
        lines.push(&text[start..at]);
        let mut end = at + c.len_utf8();
        if c == '\r' && chars.peek().is_some_and(|&(_, next)| next == '\n') {
            chars.next();
            end += 1;
        }
        start = end;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// How many lines `bytes.splitlines` finds in `data`: a break is `\n`, `\r` or
/// `\r\n`, and a final line without one still counts.
pub fn count_byte_lines(data: &[u8]) -> usize {
    let mut count = 0;
    let mut index = 0;
    let mut open = false;
    while index < data.len() {
        match data[index] {
            b'\n' => {
                count += 1;
                open = false;
            }
            b'\r' => {
                count += 1;
                open = false;
                if data.get(index + 1) == Some(&b'\n') {
                    index += 1;
                }
            }
            _ => open = true,
        }
        index += 1;
    }
    count + usize::from(open)
}

/// `text` with every `\r\n` and lone `\r` read as `\n`: what reading a file
/// in text mode gives.
fn universal_newlines(text: String) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    }
}

/// A file's text read strictly as UTF-8 in text mode, or None when it cannot
/// be read or is not UTF-8.
pub fn read_text(path: &Path) -> Option<String> {
    let data = fs::read(path).ok()?;
    String::from_utf8(data).ok().map(universal_newlines)
}

/// A file's text read as UTF-8 in text mode, invalid bytes replaced.
pub fn read_text_lossy(path: &Path) -> Option<String> {
    fs::read(path)
        .ok()
        .map(|data| universal_newlines(decode_lossy(&data)))
}

/// `data` decoded as UTF-8 with invalid bytes replaced, line breaks kept as
/// they are.
pub fn decode_lossy(data: &[u8]) -> String {
    String::from_utf8_lossy(data).into_owned()
}

/// `count` spaces: the blank a skipped span of `count` characters leaves.
pub fn blank(span: &str) -> String {
    " ".repeat(span.chars().count())
}

/// The directory part of a `/`-separated path: everything before its last
/// `/`, with trailing slashes dropped, as `os.path.dirname` reads it.
pub fn dirname(path: &str) -> &str {
    match path.rfind('/') {
        None => "",
        Some(at) => {
            let head = &path[..=at];
            let trimmed = head.trim_end_matches('/');
            if trimmed.is_empty() { head } else { trimmed }
        }
    }
}

/// `dirname` joined with `path` the way `os.path.join` does: an absolute
/// `path` replaces it.
pub fn join(dir: &str, path: &str) -> String {
    if path.starts_with('/') || dir.is_empty() {
        path.to_owned()
    } else if dir.ends_with('/') {
        format!("{dir}{path}")
    } else {
        format!("{dir}/{path}")
    }
}

/// POSIX `os.path.normpath`: repeated slashes and `.` dropped, `..` folded
/// into its parent, leading `..` of a relative path kept, `.` for nothing.
pub fn normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let slashes = path.len() - path.trim_start_matches('/').len();
    let prefix = match slashes {
        0 => "",
        2 => "//",
        _ => "/",
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if !prefix.is_empty() && parts.is_empty() => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    let joined = format!("{prefix}{}", parts.join("/"));
    if joined.is_empty() {
        ".".to_owned()
    } else {
        joined
    }
}

/// `path` as `pathlib.Path` spells it on the file system: repeated slashes,
/// `.` components and a trailing slash dropped.
pub fn pathlib(path: &str) -> String {
    let absolute = path.starts_with('/');
    let parts: Vec<&str> = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let joined = parts.join("/");
    match (absolute, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_owned(),
        (false, false) => joined,
    }
}

/// Whether `path`, relative to `root` and spelled the `pathlib` way, names
/// something that exists (a symbolic link is followed).
pub fn exists(root: &Path, path: &str) -> bool {
    root.join(pathlib(path)).exists()
}

/// `urllib.parse.unquote`: `%XX` escapes decoded as UTF-8, invalid sequences
/// replaced, a `%` without two hex digits kept.
pub fn unquote(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = bytes.get(index + 1..index + 3);
        match hex.filter(|hex| bytes[index] == b'%' && hex.iter().all(u8::is_ascii_hexdigit)) {
            Some(hex) => {
                out.push(hex_value(hex[0]) << 4 | hex_value(hex[1]));
                index += 3;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    decode_lossy(&out)
}

fn hex_value(digit: u8) -> u8 {
    match digit {
        b'0'..=b'9' => digit - b'0',
        b'a'..=b'f' => digit - b'a' + 10,
        _ => digit - b'A' + 10,
    }
}

/// `fnmatch.fnmatchcase`: `*` matches any run (`/` included), `?` one
/// character, `[...]` and `[!...]` a set; a `[` with no closing `]` is literal.
pub fn fnmatch(name: &str, pattern: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let pattern = compile_glob(pattern);
    glob_matches(&name, &pattern)
}

/// One element of a path glob.
#[derive(Clone, Copy)]
enum PathGlob {
    /// `**/`: no directory, or any run of whole directories.
    Directories,
    /// `**`: anything, across `/`.
    Anything,
    /// `*`: anything within one name.
    Name,
    /// `?`: one character other than `/`.
    One,
    Char(char),
}

fn path_glob_items(pattern: &str) -> Vec<PathGlob> {
    let mut items = Vec::new();
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        let (item, length) = if rest.starts_with("**/") {
            (PathGlob::Directories, 3)
        } else if rest.starts_with("**") {
            (PathGlob::Anything, 2)
        } else {
            let item = match c {
                '*' => PathGlob::Name,
                '?' => PathGlob::One,
                _ => PathGlob::Char(c),
            };
            (item, c.len_utf8())
        };
        items.push(item);
        rest = &rest[length..];
    }
    items
}

fn path_glob_matches(name: &[char], items: &[PathGlob]) -> bool {
    let Some((item, rest)) = items.split_first() else {
        return name.is_empty();
    };
    let tail = |at: usize| path_glob_matches(&name[at..], rest);
    match item {
        PathGlob::Directories => {
            (0..=name.len()).any(|at| (at == 0 || name[at - 1] == '/') && tail(at))
        }
        PathGlob::Anything => (0..=name.len()).any(tail),
        PathGlob::Name => (0..=name.len())
            .take_while(|at| *at == 0 || name[at - 1] != '/')
            .any(tail),
        PathGlob::One => name.first().is_some_and(|c| *c != '/') && tail(1),
        PathGlob::Char(c) => name.first() == Some(c) && tail(1),
    }
}

/// Whether the whole of `path` matches `pattern`, a path glob: `*` and `?`
/// stay within one name, `**` crosses `/`, and `**/` also matches no
/// directory at all (`**/x/**` holds `x/y`).
pub fn path_glob(path: &str, pattern: &str) -> bool {
    let name: Vec<char> = path.chars().collect();
    path_glob_matches(&name, &path_glob_items(pattern))
}

enum GlobItem {
    Any,
    One,
    Char(char),
    Set {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

fn compile_glob(pattern: &str) -> Vec<GlobItem> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut items = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        index += 1;
        match c {
            '*' => {
                if !matches!(items.last(), Some(GlobItem::Any)) {
                    items.push(GlobItem::Any);
                }
            }
            '?' => items.push(GlobItem::One),
            '[' => match parse_set(&chars, index) {
                Some((item, next)) => {
                    items.push(item);
                    index = next;
                }
                None => items.push(GlobItem::Char('[')),
            },
            _ => items.push(GlobItem::Char(c)),
        }
    }
    items
}

/// The set opened by a `[` just before `start`, and the index after its
/// `]`; None when no `]` closes it.
fn parse_set(chars: &[char], start: usize) -> Option<(GlobItem, usize)> {
    let mut index = start;
    if chars.get(index) == Some(&'!') {
        index += 1;
    }
    if chars.get(index) == Some(&']') {
        index += 1;
    }
    while chars.get(index).is_some_and(|c| *c != ']') {
        index += 1;
    }
    if index >= chars.len() {
        return None;
    }
    let mut body = &chars[start..index];
    let negated = body.first() == Some(&'!');
    if negated {
        body = &body[1..];
    }
    let mut ranges = Vec::new();
    let mut at = 0;
    while at < body.len() {
        if at + 2 < body.len() && body[at + 1] == '-' {
            if body[at] <= body[at + 2] {
                ranges.push((body[at], body[at + 2]));
            }
            at += 3;
        } else {
            ranges.push((body[at], body[at]));
            at += 1;
        }
    }
    Some((GlobItem::Set { negated, ranges }, index + 1))
}

fn glob_matches(name: &[char], pattern: &[GlobItem]) -> bool {
    let (mut n, mut p) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        let step = match pattern.get(p) {
            Some(GlobItem::Any) => {
                star = Some((p, n));
                p += 1;
                continue;
            }
            Some(GlobItem::One) => true,
            Some(GlobItem::Char(c)) => *c == name[n],
            Some(GlobItem::Set { negated, ranges }) => {
                let inside = ranges.iter().any(|(lo, hi)| (*lo..=*hi).contains(&name[n]));
                inside != *negated
            }
            None => false,
        };
        if step {
            n += 1;
            p += 1;
        } else if let Some((star_p, star_n)) = star {
            p = star_p + 1;
            n = star_n + 1;
            star = Some((star_p, star_n + 1));
        } else {
            return false;
        }
    }
    pattern[p..]
        .iter()
        .all(|item| matches!(item, GlobItem::Any))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_matches_str_splitlines() {
        assert_eq!(
            splitlines("a\x0cb\x1cc\u{85}d\u{2028}e\r\nf\rg"),
            ["a", "b", "c", "d", "e", "f", "g"]
        );
        assert_eq!(splitlines("a\n"), ["a"]);
        assert_eq!(splitlines("a\n\n"), ["a", ""]);
        assert!(splitlines("").is_empty());
    }

    #[test]
    fn byte_lines_match_bytes_splitlines() {
        assert_eq!(count_byte_lines(b"a\n"), 1);
        assert_eq!(count_byte_lines(b"a\n\n"), 2);
        assert_eq!(count_byte_lines(b""), 0);
        assert_eq!(count_byte_lines(b"a\r\nb"), 2);
        assert_eq!(count_byte_lines(b"a\rb\x0cc\x0bd\x1ce"), 2);
    }

    #[test]
    fn normpath_and_dirname_are_posix() {
        assert_eq!(normpath("docs/./a//b/../c.md"), "docs/a/c.md");
        assert_eq!(normpath("docs/../../x"), "../x");
        assert_eq!(normpath(""), ".");
        assert_eq!(normpath("a/.."), ".");
        assert_eq!(normpath("/../a"), "/a");
        assert_eq!(dirname("docs/a.md"), "docs");
        assert_eq!(dirname("a.md"), "");
        assert_eq!(pathlib("tests/"), "tests");
        assert_eq!(pathlib("./a//b/."), "a/b");
    }

    #[test]
    fn fnmatch_reads_sets_and_stars_across_slashes() {
        assert!(fnmatch("docs/a/b.md", "*.md"));
        assert!(fnmatch("tools/run.py", "tools/[a-s]*.py"));
        assert!(!fnmatch("tools/xun.py", "tools/[a-s]*.py"));
        assert!(fnmatch("tools/xun.py", "tools/[!a-s]*.py"));
        assert!(fnmatch("a[b", "a[b"));
        assert!(fnmatch("ab", "a?"));
        assert!(!fnmatch("abc", "a?"));
    }

    #[test]
    fn path_globs_keep_one_star_within_a_name() {
        for (path, pattern) in [
            ("a/b.txt", "a/*.txt"),
            ("a/b/c.txt", "a/**"),
            ("x/y", "**/x/**"),
            ("p/q/x/y", "**/x/**"),
            ("x.txt", "**/x.txt"),
            ("ab", "a?"),
            ("é/b", "?/*"),
        ] {
            assert!(path_glob(path, pattern), "{path} {pattern}");
        }
        for (path, pattern) in [
            ("a/b/c.txt", "a/*.txt"),
            ("a/", "a?"),
            ("xx/y", "**/x/**"),
            ("a.txt.bak", "*.txt"),
            ("b.txt", "a/**"),
        ] {
            assert!(!path_glob(path, pattern), "{path} {pattern}");
        }
    }

    #[test]
    fn unquote_decodes_percent_escapes() {
        assert_eq!(unquote("a%20b%zz%"), "a b%zz%");
        assert_eq!(unquote("%C3%A9"), "é");
        assert_eq!(unquote("%C3"), "\u{fffd}");
    }
}
