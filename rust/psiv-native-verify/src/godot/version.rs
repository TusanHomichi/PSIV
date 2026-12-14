//! Godot version parsing, `.godot-version` reading, `--version` output parsing,
//! and release equivalence (`4.7` == `4.7.0`).

use std::fmt;
use std::fs;
use std::path::Path;
use std::str::FromStr;

use super::GodotError;

/// A validated pinned Godot version string (`major.minor` or `major.minor.patch`).
///
/// Keeps the original textual spelling so release URLs, `godot-downloads.json`
/// keys, and diagnostics match `.godot-version` verbatim while exposing numeric
/// components and release-equivalence checks.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GodotVersion {
    raw: String,
    major: u32,
    minor: u32,
    patch: Option<u32>,
}

impl GodotVersion {
    /// Parse a Godot version string matching `\A\d+\.\d+(?:\.\d+)?\Z`.
    pub fn parse(text: &str) -> Result<Self, GodotError> {
        parse_pinned_version(text).ok_or_else(|| {
            GodotError::new(format!(
                "Godot version must hold one version such as 4.7.1, not {text:?}"
            ))
        })
    }

    /// Original textual form (for example `"4.7.1"` or `"4.7"`).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// Major version component.
    #[must_use]
    pub const fn major(&self) -> u32 {
        self.major
    }

    /// Minor version component.
    #[must_use]
    pub const fn minor(&self) -> u32 {
        self.minor
    }

    /// Optional patch version component (`None` for two-field versions like `4.7`).
    #[must_use]
    pub const fn patch(&self) -> Option<u32> {
        self.patch
    }

    /// Three-component release triple, treating an omitted patch as `0`.
    #[must_use]
    pub const fn normalized_triple(&self) -> (u32, u32, u32) {
        let patch = match self.patch {
            Some(patch) => patch,
            None => 0,
        };
        (self.major, self.minor, patch)
    }

    /// True when `self` and `other` name the same release (`4.7` equals `4.7.0`).
    #[must_use]
    pub const fn same_release(&self, other: &Self) -> bool {
        let (l_maj, l_min, l_pat) = self.normalized_triple();
        let (r_maj, r_min, r_pat) = other.normalized_triple();
        l_maj == r_maj && l_min == r_min && l_pat == r_pat
    }
}

impl fmt::Display for GodotVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.raw)
    }
}

impl AsRef<str> for GodotVersion {
    fn as_ref(&self) -> &str {
        &self.raw
    }
}

impl FromStr for GodotVersion {
    type Err = GodotError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

fn parse_ascii_u32(part: &str) -> Option<u32> {
    if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    part.parse::<u32>().ok()
}

fn parse_pinned_version(text: &str) -> Option<GodotVersion> {
    let mut parts = text.split('.');
    let major = parse_ascii_u32(parts.next()?)?;
    let minor = parse_ascii_u32(parts.next()?)?;
    let patch = match parts.next() {
        None => None,
        Some(part) => Some(parse_ascii_u32(part)?),
    };
    if parts.next().is_some() {
        return None;
    }
    Some(GodotVersion {
        raw: text.to_owned(),
        major,
        minor,
        patch,
    })
}

/// Read the pinned Godot version from `.godot-version` at `path`.
pub fn required_version(path: &Path) -> Result<GodotVersion, GodotError> {
    let raw = fs::read_to_string(path).map_err(|error| {
        GodotError::new(format!("cannot read the pinned Godot version: {error}"))
    })?;
    let trimmed = raw.trim();
    parse_pinned_version(trimmed).ok_or_else(|| {
        GodotError::new(format!(
            "{} must hold one version such as 4.7.1, not {trimmed:?}",
            path.display()
        ))
    })
}

/// Parsed version and build status from `godot --version` stdout.
///
/// For example, `4.7.1.stable.official.a13da4feb` parses as version `"4.7.1"`
/// and status `"stable"`, while a `.0` release (`4.7.stable.official.abc`)
/// parses as version `"4.7"` and status `"stable"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportedVersion {
    pub version: String,
    pub status: String,
}

impl ReportedVersion {
    /// True when the reported build status is `"stable"`.
    #[must_use]
    pub fn is_stable(&self) -> bool {
        self.status == "stable"
    }

    /// Diagnostic label for the build status (`"with no build status"` when empty).
    #[must_use]
    pub fn status_label(&self) -> &str {
        if self.status.is_empty() {
            "with no build status"
        } else {
            &self.status
        }
    }

    /// True when the build is stable and matches `required` by release equivalence.
    #[must_use]
    pub fn matches_required(&self, required: &GodotVersion) -> bool {
        self.is_stable() && same_version(&self.version, required.as_str())
    }
}

/// Extract the leading numeric version fields and following build status from
/// `godot --version` output.
#[must_use]
pub fn reported_version(output: &str) -> Option<ReportedVersion> {
    let first = output.split_whitespace().next()?;
    let fields: Vec<&str> = first.split('.').collect();
    let mut numbers = Vec::new();
    for field in &fields {
        if field.is_empty() || !field.bytes().all(|byte| byte.is_ascii_digit()) {
            break;
        }
        numbers.push(*field);
    }
    if numbers.len() < 2 {
        return None;
    }
    let status = fields.get(numbers.len()).copied().unwrap_or("");
    Some(ReportedVersion {
        version: numbers.join("."),
        status: status.to_owned(),
    })
}

fn parse_comparison_fields(version: &str) -> Option<Vec<u32>> {
    let mut values = Vec::new();
    for part in version.split('.') {
        values.push(parse_ascii_u32(part)?);
    }
    if values.len() < 2 {
        return None;
    }
    while values.len() < 3 {
        values.push(0);
    }
    Some(values)
}

/// True when two numeric version strings name the same release (`4.7` is `4.7.0`).
///
/// Malformed strings return `false`.
#[must_use]
pub fn same_version(left: &str, right: &str) -> bool {
    match (
        parse_comparison_fields(left),
        parse_comparison_fields(right),
    ) {
        (Some(l), Some(r)) => l == r,
        _ => false,
    }
}
