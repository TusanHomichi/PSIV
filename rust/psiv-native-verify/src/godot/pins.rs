//! Release checksum parsing (`SHA512-SUMS.txt`) and deterministic
//! `godot-downloads.json` generation without live network access.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::path::Path;

use serde_json::{Map, Value};

use super::version::GodotVersion;
use super::{GodotError, RELEASE_URL_BASE, SUMS_FILE};

/// Official release download kinds pinned in `tools/godot-downloads.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DownloadKind {
    Editor,
    Templates,
}

impl DownloadKind {
    /// Canonical serialization and verification order.
    pub const ALL: [Self; 2] = [Self::Editor, Self::Templates];

    /// JSON object key used in `tools/godot-downloads.json`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Editor => "editor",
            Self::Templates => "templates",
        }
    }

    /// Official release asset file name for `version`.
    #[must_use]
    pub fn file_name(self, version: &GodotVersion) -> String {
        match self {
            Self::Editor => format!("Godot_v{version}-stable_linux.x86_64.zip"),
            Self::Templates => format!("Godot_v{version}-stable_export_templates.tpz"),
        }
    }

    /// Official GitHub release download URL for this asset at `version`.
    #[must_use]
    pub fn release_url(self, version: &GodotVersion) -> String {
        release_url(version, &self.file_name(version))
    }
}

impl fmt::Display for DownloadKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Official release URL for `file` published under Godot `version`-stable.
#[must_use]
pub fn release_url(version: &GodotVersion, file: &str) -> String {
    format!("{RELEASE_URL_BASE}/{version}-stable/{file}")
}

/// Official release URL for `SHA512-SUMS.txt` at `version`.
#[must_use]
pub fn sums_url(version: &GodotVersion) -> String {
    release_url(version, SUMS_FILE)
}

/// True when `text` is a lowercase 128-character hexadecimal SHA-512 digest.
#[must_use]
pub const fn is_sha512(text: &str) -> bool {
    crate::is_lowercase_hex(text, 128)
}

/// One pinned release download entry (`file` and lowercase hex `sha512`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedDownload {
    pub file: String,
    pub sha512: String,
}

impl PinnedDownload {
    fn to_json_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("file".to_owned(), Value::String(self.file.clone()));
        obj.insert("sha512".to_owned(), Value::String(self.sha512.clone()));
        Value::Object(obj)
    }
}

/// All pinned official downloads for a single Godot release version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionPins {
    pub version: GodotVersion,
    pub editor: PinnedDownload,
    pub templates: PinnedDownload,
}

impl VersionPins {
    /// Look up the pinned download for `kind`.
    #[must_use]
    pub const fn get(&self, kind: DownloadKind) -> &PinnedDownload {
        match kind {
            DownloadKind::Editor => &self.editor,
            DownloadKind::Templates => &self.templates,
        }
    }

    /// Build the `{ "<version>": { "editor": ..., "templates": ... } }` JSON value.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        let mut kinds = Map::new();
        for kind in DownloadKind::ALL {
            kinds.insert(kind.as_str().to_owned(), self.get(kind).to_json_value());
        }
        let mut root = Map::new();
        root.insert(self.version.as_str().to_owned(), Value::Object(kinds));
        Value::Object(root)
    }

    /// Render the exact file bytes `tools/godot.py pin` writes and
    /// `psiv-check`'s `godot_pins` check enforces: two-space pretty JSON,
    /// `editor` then `templates`, `file` then `sha512`, ASCII-escaped, with
    /// one trailing LF.
    pub fn to_pins_json(&self) -> Result<String, GodotError> {
        let pretty = serde_json::to_string_pretty(&self.to_json_value())
            .map_err(|error| GodotError::new(format!("cannot encode Godot pins JSON: {error}")))?;
        let mut out = String::with_capacity(pretty.len() + 1);
        for ch in pretty.chars() {
            if ch <= '~' {
                out.push(ch);
            } else {
                for unit in ch.encode_utf16(&mut [0; 2]) {
                    write!(out, "\\u{unit:04x}").map_err(|error| {
                        GodotError::new(format!("cannot format Godot pins JSON: {error}"))
                    })?;
                }
            }
        }
        out.push('\n');
        Ok(out)
    }
}

/// Extract `version`'s pinned editor and template downloads from release
/// `SHA512-SUMS.txt` text (`<sha512>  <file>` or `<sha512> *<file>` lines).
pub fn pins_from_sums(version: &GodotVersion, sums: &str) -> Result<VersionPins, GodotError> {
    let mut listed: BTreeMap<&str, &str> = BTreeMap::new();
    for line in sums.lines() {
        let mut words = line.split_whitespace();
        let (Some(digest), Some(file), None) = (words.next(), words.next(), words.next()) else {
            continue;
        };
        if is_sha512(digest) {
            listed.insert(file.trim_start_matches('*'), digest);
        }
    }

    let lookup = |kind: DownloadKind| -> Result<PinnedDownload, GodotError> {
        let name = kind.file_name(version);
        let Some(&sha512) = listed.get(name.as_str()) else {
            return Err(GodotError::new(format!(
                "Godot {version}'s {SUMS_FILE} lists no SHA-512 for {name}"
            )));
        };
        Ok(PinnedDownload {
            file: name,
            sha512: sha512.to_owned(),
        })
    };

    Ok(VersionPins {
        version: version.clone(),
        editor: lookup(DownloadKind::Editor)?,
        templates: lookup(DownloadKind::Templates)?,
    })
}

/// Write `downloads_path` for `version` from supplied `SHA512-SUMS.txt` text,
/// replacing any previously pinned version.
///
/// Performs no network access; callers supply the manifest text directly.
pub fn pin(
    version: &GodotVersion,
    downloads_path: &Path,
    sums_text: &str,
) -> Result<VersionPins, GodotError> {
    let pins = pins_from_sums(version, sums_text)?;
    let rendered = pins.to_pins_json()?;
    let invalid = || GodotError::new(format!("cannot write {}", downloads_path.display()));
    let name = downloads_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(invalid)?;
    let dir = downloads_path.parent().ok_or_else(invalid)?;
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(invalid());
    }
    if crate::certification::orchestrate::stopped_signal().is_some() {
        return Err(GodotError::new("checksum pin update interrupted"));
    }
    crate::certification::provenance::write_json_atomic(dir, name, &rendered).map_err(|error| {
        GodotError::new(format!(
            "cannot write {}: {error}",
            downloads_path.display()
        ))
    })?;
    Ok(pins)
}

/// Write `downloads_path` for `version` by invoking caller-supplied `fetch`
/// with [`sums_url(version)`], replacing any previously pinned version.
///
/// Performs no live network I/O itself; callers inject the text provider.
pub fn pin_with_fetcher<F>(
    version: &GodotVersion,
    downloads_path: &Path,
    mut fetch: F,
) -> Result<VersionPins, GodotError>
where
    F: FnMut(&str) -> Result<String, GodotError>,
{
    let url = sums_url(version);
    let sums_text = fetch(&url)?;
    pin(version, downloads_path, &sums_text)
}
