//! The checks' patterns use look-around and back-references, so they compile
//! with `fancy_regex`, which backtracks the way the patterns were written
//! for: leftmost match first, each alternative and quantifier in priority
//! order. These helpers keep its fallible API out of the rules.

use fancy_regex::{Captures, Match, Regex, RegexBuilder, RegexInput};

/// How many backtracking steps one search may take before it is a bug in the
/// pattern rather than a slow line.
const BACKTRACK_LIMIT: usize = 100_000_000;

/// `pattern` compiled; a pattern that does not compile is a bug in this crate.
pub fn compile(pattern: &str) -> Regex {
    RegexBuilder::new(pattern)
        .backtrack_limit(BACKTRACK_LIMIT)
        .build()
        .unwrap_or_else(|error| panic!("pattern {pattern:?} does not compile: {error}"))
}

fn checked<T>(re: &Regex, result: fancy_regex::Result<T>) -> T {
    result.unwrap_or_else(|error| panic!("pattern {:?} failed: {error}", re.as_str()))
}

/// Every non-overlapping match of `re` in `text`, leftmost first.
pub fn find_all<'t>(re: &Regex, text: &'t str) -> Vec<Match<'t>> {
    re.find_iter(text).map(|found| checked(re, found)).collect()
}

/// Every non-overlapping match of `re` in `text` with its groups.
pub fn captures_all<'t>(re: &Regex, text: &'t str) -> Vec<Captures<'t, str>> {
    re.captures_iter(text)
        .map(|found| checked(re, found))
        .collect()
}

/// The leftmost match of `re` in `text`.
pub fn search<'t>(re: &Regex, text: &'t str) -> Option<Match<'t>> {
    checked(re, re.find(text))
}

/// The match of `re` that starts exactly at byte `pos` of `text`; the
/// pattern still sees the text before `pos`.
pub fn match_at<'t>(re: &Regex, text: &'t str, pos: usize) -> Option<Captures<'t, str>> {
    checked(
        re,
        re.captures_input(RegexInput::new(text).from_pos(pos).anchored(true)),
    )
}
