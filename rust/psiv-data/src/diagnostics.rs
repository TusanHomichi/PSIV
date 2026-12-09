//! Structured spanned compiler and pack-validation diagnostics (`F-03`).
//!
//! All distance and scoring math uses pure integer arithmetic so this module
//! stays strictly float-free (`psiv-check float`).

use std::fmt::{self, Write as _};

/// Diagnostic severity level reported by script parsing and pack validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DiagnosticSeverity {
    /// A hard defect that stops compilation or pack loading.
    Error,
    /// A non-fatal advisory message.
    Warning,
}

impl fmt::Display for DiagnosticSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Error => f.write_str("error"),
            Self::Warning => f.write_str("warning"),
        }
    }
}

/// 1-based source location span within a script or data file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SourceSpan {
    /// Logical file path or label (e.g. `"scenes/intro.script"`).
    pub file: String,
    /// 1-based line number.
    pub line: usize,
    /// 1-based column number in Unicode scalar values.
    pub col: usize,
    /// Highlighted span width in characters (at least 1 when rendered).
    pub len: usize,
}

impl SourceSpan {
    /// Constructs a new [`SourceSpan`] with length clamped to at least 1.
    #[must_use]
    pub fn new(file: impl Into<String>, line: usize, col: usize, len: usize) -> Self {
        Self {
            file: file.into(),
            line: line.max(1),
            col: col.max(1),
            len: len.max(1),
        }
    }
}

impl fmt::Display for SourceSpan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.col)
    }
}

/// One structured compiler or validation diagnostic with optional source span and hint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Error or warning severity.
    pub severity: DiagnosticSeverity,
    /// Optional 1-based source span locating the offending token or op.
    pub span: Option<SourceSpan>,
    /// Stable diagnostic code or kind (e.g. `"E001"` or `"scene.unknown_op"`).
    pub code: String,
    /// Human-readable description of the defect.
    pub message: String,
    /// Optional actionable remediation hint (for example a closest-match suggestion).
    pub hint: Option<String>,
}

impl Diagnostic {
    /// Constructs an error diagnostic with code and message.
    #[must_use]
    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: DiagnosticSeverity::Error,
            span: None,
            code: code.into(),
            message: message.into(),
            hint: None,
        }
    }

    /// Constructs a warning diagnostic with code and message.
    #[must_use]
    pub fn warning(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: DiagnosticSeverity::Warning,
            span: None,
            code: code.into(),
            message: message.into(),
            hint: None,
        }
    }

    /// Attaches a source span to this diagnostic.
    #[must_use]
    pub fn with_span(mut self, span: SourceSpan) -> Self {
        self.span = Some(span);
        self
    }

    /// Attaches an optional source span to this diagnostic.
    #[must_use]
    pub fn with_optional_span(mut self, span: Option<SourceSpan>) -> Self {
        self.span = span;
        self
    }

    /// Attaches a remediation hint shown on a `= help:` line.
    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Attaches an optional remediation hint.
    #[must_use]
    pub fn with_optional_hint(mut self, hint: Option<String>) -> Self {
        self.hint = hint;
        self
    }

    /// Formats the diagnostic in compiler style, including a source gutter and
    /// caret underline when `source` contains the spanned line.
    #[must_use]
    pub fn format_with_source(&self, source: Option<&str>) -> String {
        let mut out = format!("{}[{}]: {}", self.severity, self.code, self.message);
        let mut rendered_gutter = None;

        if let Some(span) = &self.span {
            let _ = write!(out, "\n  --> {span}");
            if let Some(src_line) =
                source.and_then(|src| src.lines().nth(span.line.saturating_sub(1)))
            {
                let clean_src = src_line.trim_end_matches('\r');
                let line_str = span.line.to_string();
                let gutter_w = line_str.len().max(1);
                let _ = write!(out, "\n {:>gutter_w$} |", "");
                let _ = write!(out, "\n {line_str:>gutter_w$} | {clean_src}");
                let target_offset = span.col.saturating_sub(1);
                let mut prefix = String::new();
                let mut taken = 0usize;
                for ch in clean_src.chars().take(target_offset) {
                    prefix.push(if ch == '\t' { '\t' } else { ' ' });
                    taken += 1;
                }
                for _ in taken..target_offset {
                    prefix.push(' ');
                }
                let carets = "^".repeat(span.len.max(1));
                let _ = write!(out, "\n {:>gutter_w$} | {prefix}{carets}", "");
                rendered_gutter = Some(gutter_w);
            }
        }

        if let Some(help) = &self.hint {
            match rendered_gutter {
                Some(w) => {
                    let _ = write!(out, "\n {:>w$} = help: {help}", "");
                }
                None => {
                    let _ = write!(out, "\n  = help: {help}");
                }
            }
        }

        out
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_with_source(None))
    }
}

/// Aggregated multi-error diagnostic report returned by parsers and validators.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValidationReport {
    /// Collected diagnostics in emission order.
    pub diagnostics: Vec<Diagnostic>,
}

impl ValidationReport {
    /// Creates an empty report.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends one diagnostic to this report.
    pub fn push(&mut self, diagnostic: Diagnostic) {
        self.diagnostics.push(diagnostic);
    }

    /// Appends all diagnostics from another report.
    pub fn extend(&mut self, other: ValidationReport) {
        self.diagnostics.extend(other.diagnostics);
    }

    /// Iterator over error diagnostics.
    pub fn errors(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Error)
    }

    /// Iterator over warning diagnostics.
    pub fn warnings(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Warning)
    }

    /// Number of error diagnostics.
    #[must_use]
    pub fn error_count(&self) -> usize {
        self.errors().count()
    }

    /// Number of warning diagnostics.
    #[must_use]
    pub fn warning_count(&self) -> usize {
        self.warnings().count()
    }

    /// Whether this report contains at least one error.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == DiagnosticSeverity::Error)
    }

    /// Whether this report contains zero errors.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        !self.has_errors()
    }

    /// Formats every diagnostic in this report, attaching source caret snippets
    /// when `source` is provided.
    #[must_use]
    pub fn format_with_source(&self, source: Option<&str>) -> String {
        self.diagnostics
            .iter()
            .map(|d| d.format_with_source(source))
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

impl fmt::Display for ValidationReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_with_source(None))
    }
}

/// Pure-integer Levenshtein edit distance between two strings (in Unicode scalar values).
#[must_use]
pub fn levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev = Vec::new();
    let mut curr = Vec::new();
    levenshtein_chars(&a_chars, &b_chars, &mut prev, &mut curr)
}

fn levenshtein_chars(
    a: &[char],
    b: &[char],
    prev: &mut Vec<usize>,
    curr: &mut Vec<usize>,
) -> usize {
    prev.clear();
    prev.extend(0..=b.len());
    curr.resize(b.len() + 1, 0);

    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let deletion = prev[j + 1] + 1;
            let insertion = curr[j] + 1;
            let substitution = prev[j] + cost;
            curr[j + 1] = deletion.min(insertion).min(substitution);
        }
        std::mem::swap(prev, curr);
    }

    prev[b.len()]
}

/// Returns the closest candidate identifier within a pure-integer case-insensitive
/// edit-distance threshold. Ties break deterministically by lexicographical order.
#[must_use]
pub fn suggest_closest<'a, I>(needle: &str, candidates: I) -> Option<&'a str>
where
    I: IntoIterator<Item = &'a str>,
{
    if needle.is_empty() {
        return None;
    }
    let needle_chars: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    let needle_len = needle_chars.len();
    let max_dist = match needle_len {
        0 => return None,
        1..=2 => 1,
        3..=6 => 2,
        _ => (needle_len / 3).clamp(2, 4),
    };

    let mut best: Option<(usize, &'a str)> = None;
    let mut prev = Vec::new();
    let mut curr = Vec::new();

    for cand in candidates {
        if cand.is_empty() || cand == needle {
            continue;
        }
        let cand_chars: Vec<char> = cand.chars().flat_map(char::to_lowercase).collect();
        if cand_chars.len().abs_diff(needle_len) > max_dist {
            continue;
        }
        let dist = levenshtein_chars(&needle_chars, &cand_chars, &mut prev, &mut curr);
        if dist <= max_dist
            && best.is_none_or(|(best_dist, best_str)| (dist, cand) < (best_dist, best_str))
        {
            best = Some((dist, cand));
        }
    }

    best.map(|(_, s)| s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levenshtein_and_suggest_closest_use_pure_integer_edit_distance() {
        assert_eq!(levenshtein("", ""), 0);
        assert_eq!(levenshtein("Piata", "Piata"), 0);
        assert_eq!(levenshtein("Piatta", "Piata"), 1);
        assert_eq!(levenshtein("Monomte", "Monomate"), 1);
        assert_eq!(levenshtein("kitten", "sitting"), 3);

        let candidates = ["Piata", "PiataAcademy", "Aiedo", "Monomate", "Dimate"];
        assert_eq!(suggest_closest("Piatta", candidates), Some("Piata"));
        assert_eq!(suggest_closest("monomte", candidates), Some("Monomate"));
        assert_eq!(suggest_closest("zzzzzzzzz", candidates), None);
        assert_eq!(suggest_closest("", candidates), None);
    }

    #[test]
    fn diagnostic_formats_caret_snippet_and_help_hint() {
        let src = "scene 1\nplay_sond 0x81\nend\n";
        let diag = Diagnostic::error("scene.unknown_op", "unknown statement `play_sond`")
            .with_span(SourceSpan::new("scenes/intro.script", 2, 1, 9))
            .with_hint("did you mean `play_sound`?");

        let rendered = diag.format_with_source(Some(src));
        assert!(rendered.contains("error[scene.unknown_op]: unknown statement `play_sond`"));
        assert!(rendered.contains("--> scenes/intro.script:2:1"));
        assert!(rendered.contains("2 | play_sond 0x81"));
        assert!(rendered.contains("^^^^^^^^^"));
        assert!(rendered.contains("= help: did you mean `play_sound`?"));

        let mut report = ValidationReport::new();
        report.push(diag);
        report.push(Diagnostic::warning("scene.unused", "unused label `@foo`"));
        assert!(report.has_errors());
        assert!(!report.is_ok());
        assert_eq!(report.error_count(), 1);
        assert_eq!(report.warning_count(), 1);
        assert_eq!(report.errors().count(), 1);
        assert_eq!(report.warnings().count(), 1);
    }
}
