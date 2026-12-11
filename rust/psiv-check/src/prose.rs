//! Typed scanners for the constructs the checks look for inside free text:
//! a comment, a string's value, a Markdown line or a file of no known
//! syntax. Each reads one construct by its grammar, character by character,
//! and reports what it found with its byte offsets; none of them is a
//! pattern language.
//!
//! "Word" is `char::is_alphanumeric` or `_`; a boundary is a change between
//! a word character and anything else, the text's ends counting as non-word.

use crate::text::is_word;

/// The character before byte `at` of `text`, if any.
fn before(text: &str, at: usize) -> Option<char> {
    text[..at].chars().next_back()
}

/// The character at byte `at` of `text`, if any.
fn at_char(text: &str, at: usize) -> Option<char> {
    text[at..].chars().next()
}

/// Whether a word boundary sits at byte `at`.
fn boundary(text: &str, at: usize) -> bool {
    before(text, at).is_some_and(is_word) != at_char(text, at).is_some_and(is_word)
}

/// The byte length of the run of ASCII digits at the start of `text`.
fn digits(text: &str) -> usize {
    text.bytes().take_while(u8::is_ascii_digit).count()
}

/// A delivery lane's name, the attribution of a finding to whoever ran it
/// (issue #120): a hyphenated name ending in "lane" (`oracle-lane's`,
/// `battle-scout-lane`) or a lane id (`lane A4`, `lanes P88b`). A document
/// says what the cartridge does and how to reproduce it; who found it is in
/// the Git log.
///
/// Each comes with its byte offset. The hyphenated name ends in "lane" or
/// "lanes", with an optional `'s`; the lane id is the word `lane`/`lanes`
/// (either case at the start), a space, one to four capitals, digits and an
/// optional lower-case letter, standing alone.
pub fn lane_names(text: &str) -> Vec<(usize, &str)> {
    let mut found = Vec::new();
    let is_part = |c: char| is_word(c) || c == '-';
    let mut at = 0;
    while at < text.len() {
        let Some(c) = at_char(text, at) else { break };
        if !is_part(c) {
            at += c.len_utf8();
            continue;
        }
        let run_end = text[at..]
            .find(|c: char| !is_part(c))
            .map_or(text.len(), |end| at + end);
        let start =
            at + (text[at..run_end].len() - text[at..run_end].trim_start_matches('-').len());
        let run = &text[start..run_end];
        if let Some(name) = hyphenated_lane(text, start, run_end, run) {
            found.push((start, name));
        } else if let Some(id) = lane_id(text, start, run) {
            found.push((start, id));
            at = start + id.len();
            continue;
        }
        at = run_end;
    }
    found
}

/// The hyphenated lane name the word run `run` (from `start` to `end` in
/// `text`) spells, with its `'s` when one follows.
fn hyphenated_lane<'t>(text: &'t str, start: usize, end: usize, run: &str) -> Option<&'t str> {
    let stem = run
        .strip_suffix("-lane")
        .or_else(|| run.strip_suffix("-lanes"))?;
    if stem.is_empty() {
        return None;
    }
    let rest = &text[end..];
    let possessive = rest
        .strip_prefix("'s")
        .is_some_and(|after| !after.starts_with(|c: char| is_word(c) || c == '-'));
    Some(&text[start..end + if possessive { 2 } else { 0 }])
}

/// The lane id that opens at the word run `run` at `start`.
fn lane_id<'t>(text: &'t str, start: usize, run: &str) -> Option<&'t str> {
    let word = ["lanes", "Lanes", "lane", "Lane"]
        .into_iter()
        .find(|word| run == *word)?;
    if !boundary(text, start) {
        return None;
    }
    let id = text[start + word.len()..].strip_prefix(' ')?;
    let capitals = id.bytes().take_while(u8::is_ascii_uppercase).count();
    let numbers = digits(&id[capitals..]);
    if !(1..=4).contains(&capitals) || numbers == 0 {
        return None;
    }
    let mut end = capitals + numbers;
    if id[end..].starts_with(|c: char| c.is_ascii_lowercase()) {
        end += 1;
    }
    if id[end..].starts_with(is_word) {
        return None;
    }
    let total = word.len() + 1 + end;
    Some(&text[start..start + total])
}

/// The first date, `YYYY-MM-DD`, written as a whole word in `text`.
pub fn first_date(text: &str) -> Option<&str> {
    (0..text.len())
        .filter(|at| text.is_char_boundary(*at) && boundary(text, *at))
        .find_map(|at| date_at(text, at))
}

/// The date, `YYYY-MM-DD` then a word boundary, that opens `text` at `at`.
pub fn date_at(text: &str, at: usize) -> Option<&str> {
    let rest = text.as_bytes().get(at..)?;
    let shape = [4, 2, 2];
    let mut end = 0;
    for (index, width) in shape.into_iter().enumerate() {
        if index > 0 {
            if rest.get(end) != Some(&b'-') {
                return None;
            }
            end += 1;
        }
        if rest
            .get(end..end + width)?
            .iter()
            .any(|b| !b.is_ascii_digit())
        {
            return None;
        }
        end += width;
    }
    boundary(text, at + end).then(|| &text[at..at + end])
}

/// The `[A-Za-z0-9._-]` characters a name in a path may hold.
fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
}

/// A run evidence directory named in `text` (issue #119): under a
/// `build/` that starts a word, a first component ending in `evidence`,
/// `lanes`, or a component path ending in a tool's timestamped receipt,
/// `<8 digits>T<6 digits>Z-<7 to 40 lower-case hex digits>`.
pub fn evidence_paths(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = text[from..].find("build/") {
        let at = from + offset;
        let end = if boundary(text, at) {
            evidence_end(text, at + "build/".len())
        } else {
            None
        };
        match end {
            Some(end) => {
                found.push(&text[at..end]);
                from = end;
            }
            None => from = at + 1,
        }
    }
    found
}

/// Where an evidence path whose components start at `start` ends.
fn evidence_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let component_end = |from: usize| {
        bytes[from..]
            .iter()
            .position(|byte| !is_name_byte(*byte))
            .map_or(bytes.len(), |length| from + length)
    };
    let first = component_end(start);
    // The last `evidence` in the first component with a boundary after it.
    let evidence = text[start..first]
        .match_indices("evidence")
        .map(|(at, word)| start + at + word.len())
        .filter(|end| boundary(text, *end))
        .last();
    if evidence.is_some() {
        return evidence;
    }
    if text[start..].starts_with("lanes") && boundary(text, start + "lanes".len()) {
        return Some(start + "lanes".len());
    }
    // The deepest receipt directory, after as many components as hold one.
    let mut component = start;
    let mut deepest = None;
    loop {
        if let Some(end) = receipt_stamp(text, component) {
            deepest = Some(end);
        }
        let end = component_end(component);
        if end == component || bytes.get(end) != Some(&b'/') {
            return deepest;
        }
        component = end + 1;
    }
}

/// The end of a receipt directory's name opening at `at`:
/// `20261006T230810Z-1b01ee7`.
fn receipt_stamp(text: &str, at: usize) -> Option<usize> {
    let rest = &text.as_bytes()[at..];
    let stamp = rest.get(..17)?;
    let shape_ok = stamp[..8].iter().all(u8::is_ascii_digit)
        && stamp[8] == b'T'
        && stamp[9..15].iter().all(u8::is_ascii_digit)
        && stamp[15..17] == *b"Z-";
    if !shape_ok {
        return None;
    }
    let hex = rest[17..]
        .iter()
        .take_while(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        .count();
    let end = at + 17 + hex;
    ((7..=40).contains(&hex) && boundary(text, end)).then_some(end)
}

/// A URL with a scheme in `text`: `(start, end, scheme)`. The scheme starts
/// with a letter at a word boundary and runs over letters, digits, `+`, `.`
/// and `-` to `://`; the URL runs to the next whitespace.
pub fn urls(text: &str) -> Vec<(usize, usize, &str)> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = text[from..].find("://") {
        let colon = from + offset;
        let scheme_start = text[..colon]
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
            .last()
            .map_or(colon, |(at, _)| at);
        // The leftmost letter in the run that opens a word starts the scheme.
        let start = (scheme_start..colon).find(|at| {
            text[*at..].starts_with(|c: char| c.is_ascii_alphabetic()) && boundary(text, *at)
        });
        let Some(start) = start.filter(|start| *start >= from) else {
            from = colon + "://".len();
            continue;
        };
        let end = text[colon..]
            .find(char::is_whitespace)
            .map_or(text.len(), |length| colon + length);
        found.push((start, end, &text[start..colon]));
        from = end;
    }
    found
}

/// The characters that may end a host home directory's user name.
fn ends_user(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '/' | '.' | ',' | ';' | ':' | ')' | ']' | '}' | '>' | '"' | '\'' | '`'
        )
}

/// Every `/home/<user>` or `/Users/<user>` in `text` that is not part of a
/// longer path or a variable: the user name is the shortest run of
/// `[A-Za-z0-9._-]` that a separator, punctuation or the end follows.
pub fn home_directories(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let Some(home) = ["/home/", "/Users/"]
            .into_iter()
            .find(|home| rest.starts_with(home))
        else {
            at += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let opens = !before(text, at)
            .is_some_and(|c| is_word(c) || matches!(c, '.' | '~' | '/' | '$' | '-'));
        let name_start = at + home.len();
        let bytes = text.as_bytes();
        let mut end = name_start;
        let mut found_end = None;
        while opens && end < bytes.len() && is_name_byte(bytes[end]) {
            end += 1;
            if at_char(text, end).is_none_or(ends_user) {
                found_end = Some(end);
                break;
            }
        }
        match found_end {
            Some(end) => {
                found.push(&text[at..end]);
                at = end;
            }
            None => at += 1,
        }
    }
    found
}

/// `version` as `text` writes it out: not inside a longer number (no digit
/// or `.` before it, no digit or `.digit` after it); a `v` before is fine.
pub fn version_in<'t>(text: &'t str, version: &str) -> Option<&'t str> {
    text.match_indices(version)
        .find(|(at, _)| {
            let end = at + version.len();
            let after = &text[end..];
            !before(text, *at).is_some_and(|c| c.is_ascii_digit() || c == '.')
                && !after.starts_with(|c: char| c.is_ascii_digit())
                && !(after.starts_with('.') && after[1..].starts_with(|c: char| c.is_ascii_digit()))
        })
        .map(|(_, found)| found)
}

/// Every issue reference `#N` in `text`: `(start, end, N)` with the digits
/// ending at a word boundary.
pub fn issue_refs(text: &str) -> Vec<(usize, usize, &str)> {
    text.match_indices('#')
        .filter_map(|(at, _)| {
            let count = digits(&text[at + 1..]);
            let end = at + 1 + count;
            (count > 0 && boundary(text, end)).then(|| (at, end, &text[at + 1..end]))
        })
        .collect()
}

/// Whether `text` holds a deferral phrase as whole words, any case:
/// `until`, `deferred`, `pending`, `stopgap`, `follow-up`, `tracked in` or
/// `not yet` (the two-word phrases split by any whitespace).
pub fn has_deferral(text: &str) -> bool {
    let words: Vec<(usize, usize, String)> = words(text)
        .map(|(start, end)| (start, end, text[start..end].to_lowercase()))
        .collect();
    words.iter().enumerate().any(|(index, (_, end, word))| {
        let next = words.get(index + 1);
        let next_is = |want: &str, joined: fn(&str) -> bool| {
            next.is_some_and(|(start, _, next)| next == want && joined(&text[*end..*start]))
        };
        let spaced = |gap: &str| !gap.is_empty() && gap.chars().all(char::is_whitespace);
        match word.as_str() {
            "until" | "deferred" | "pending" | "stopgap" => true,
            "follow" => next_is("up", |gap| gap == "-"),
            "tracked" => next_is("in", spaced),
            "not" => next_is("yet", spaced),
            _ => false,
        }
    })
}

/// The `(start, end)` byte span of every run of word characters in `text`.
pub fn words(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at + text[at..].find(is_word)?;
        let end = text[start..]
            .find(|c: char| !is_word(c))
            .map_or(text.len(), |length| start + length);
        at = end;
        Some((start, end))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str) -> Vec<&str> {
        lane_names(text).into_iter().map(|(_, name)| name).collect()
    }

    #[test]
    fn lane_names_and_ids() {
        assert_eq!(
            names("oracle-lane's camera; battle-scout-lane's path; core-lane's."),
            ["oracle-lane's", "battle-scout-lane's", "core-lane's"]
        );
        assert_eq!(
            names("Moved (lane A4), and lanes P88b and c9; Lane O1's"),
            ["lane A4", "lanes P88b", "Lane O1"]
        );
        for passed in [
            "A lane is a branch; each lane runs the gate.",
            "`lane_of`, the lanes merge, planes A4",
            "lane ABCDE1, lane A4b2, -lane, lane-, lanes-A4",
        ] {
            assert!(names(passed).is_empty(), "{passed}");
        }
        // Any hyphenated word ending in "lane" reads as a name.
        assert_eq!(names("out-of-lane ability"), ["out-of-lane"]);
        assert_eq!(
            names("the C8-lane's'sx --core-lane C9-lane'sx"),
            ["C8-lane's", "core-lane", "C9-lane"]
        );
    }

    #[test]
    fn dates_stand_alone() {
        assert_eq!(first_date("Tiers (2026-08-15)"), Some("2026-08-15"));
        for passed in ["12026-08-15", "2026-08-150", "x2026-08-15", "2026-8-15"] {
            assert_eq!(first_date(passed), None, "{passed}");
        }
        assert_eq!(date_at("2026-09-23 | x", 0), Some("2026-09-23"));
    }

    #[test]
    fn evidence_directories() {
        assert_eq!(
            evidence_paths("`build/lane-evidence/run.log` and build/x86-evidence/"),
            ["build/lane-evidence", "build/x86-evidence"]
        );
        assert_eq!(
            evidence_paths("build/certify/20261006T230810Z-1b01ee7/ build/lanes/p88b"),
            ["build/certify/20261006T230810Z-1b01ee7", "build/lanes"]
        );
        for passed in [
            "build/gate/<UTC stamp>-<sha>/",
            "build/certify/ build/forced/helex build/lanesplit",
            "rebuild/lanes build/evidence_x build/a/20261006T230810Z-1b01ee",
        ] {
            assert!(evidence_paths(passed).is_empty(), "{passed}");
        }
    }

    #[test]
    fn urls_and_home_directories() {
        let text = "see https://example.com/home/x and file:///home/carol/f.png";
        let schemes: Vec<&str> = urls(text).into_iter().map(|(_, _, s)| s).collect();
        assert_eq!(schemes, ["https", "file"]);
        // Inside a longer path, as in a `file://` URL not yet blanked, a
        // home directory is not one.
        assert_eq!(
            home_directories("file:///home/carol/f.png and /home/dave. `/Users/erin`"),
            ["/home/dave", "/Users/erin"]
        );
        assert!(home_directories("~/home/a/b $HOME/x x/home/y /home/a*").is_empty());
    }

    #[test]
    fn versions_and_issue_references() {
        assert_eq!(version_in("Godot v4.7.1 here", "4.7.1"), Some("4.7.1"));
        for passed in ["4.7.10", "14.7.1", "4.7.1.1", "x.4.7.1"] {
            assert_eq!(version_in(passed, "4.7.1"), None, "{passed}");
        }
        let refs: Vec<&str> = issue_refs("#3, ##12, #4x, #5")
            .into_iter()
            .map(|(_, _, n)| n)
            .collect();
        assert_eq!(refs, ["3", "12", "5"]);
    }

    #[test]
    fn deferral_phrases_are_whole_words() {
        for deferred in [
            "pending #3",
            "Tracked\tin #3",
            "a follow-up",
            "NOT  yet",
            "Until then",
        ] {
            assert!(has_deferral(deferred), "{deferred}");
        }
        for passed in [
            "The translator",
            "tracked code",
            "follow -up",
            "untill",
            "not-yet",
        ] {
            assert!(!has_deferral(passed), "{passed}");
        }
    }

    /// Edge cases each scanner was compared on against the patterns it
    /// replaced, frozen with the answers both gave.
    #[test]
    fn edge_cases_read_as_the_replaced_patterns_did() {
        assert_eq!(
            names("the C8-lane's'sx --core-lane C9-lane's x-lane-lane foo-lanes's lane A4-lane"),
            [
                "C8-lane's",
                "core-lane",
                "C9-lane's",
                "x-lane-lane",
                "foo-lanes's",
                "lane A4"
            ]
        );
        assert_eq!(
            names(
                "lane A4b Lanes ZZZZ9 lanes ZZZZZ9 lane A4bc xlane A4 _lane B2 -lane C3 \u{e9}-lane"
            ),
            ["lane A4b", "Lanes ZZZZ9", "lane C3", "\u{e9}-lane"]
        );
        assert_eq!(
            evidence_paths(
                "build/x.evidence build/evidence_x build/foo-evidence/ build/lanes/x \
                 build/a/b/20261006T230810Z-1b01ee7/c/20261006T230810Z-abcdef01 xbuild/lanes \
                 build/20261006T230810Z-1b01ee7x"
            ),
            [
                "build/x.evidence",
                "build/foo-evidence",
                "build/lanes",
                "build/a/b/20261006T230810Z-1b01ee7/c/20261006T230810Z-abcdef01"
            ]
        );
        assert_eq!(
            home_directories(
                "/home/a /home/a/b x/home/b ~/home/c $HOME/home/d -/home/e /home/f.g. /home/h; (/home/j) /Users/l` /home/"
            ),
            [
                "/home/a", "/home/a", "/home/f", "/home/h", "/home/j", "/Users/l"
            ]
        );
        let refs: Vec<&str> = issue_refs("#12 #12a #12_ ##5 #5. #5-6")
            .into_iter()
            .map(|(_, _, number)| number)
            .collect();
        assert_eq!(refs, ["12", "5", "5", "5"]);
        for (text, deferral) in [
            ("UNTIL x", true),
            ("Pending", true),
            ("follow-up", true),
            ("tracked\tin", true),
            ("not  yet", true),
            ("follow - up", false),
            ("notyet", false),
            ("stop-gap", false),
            ("deferred_x", false),
        ] {
            assert_eq!(has_deferral(text), deferral, "{text}");
        }
    }
}
