//! Write the third-party notices every release archive carries.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt::{self, Display};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{CmdSpec, ReleaseError, Runner, godot, system_capture};

pub const NOTICES: &str = "THIRD-PARTY-NOTICES.txt";
pub const NUKED_DIRECTORY: &str = "nuked-opn2";
pub const NUKED_NAMES: [&str; 2] = ["ym3438.c", "ym3438.h"];
pub const FILES: [&str; 3] = [
    "THIRD-PARTY-NOTICES.txt",
    "nuked-opn2/ym3438.c",
    "nuked-opn2/ym3438.h",
];

pub const NUKED_LICENSE: &str = "LGPL-2.1-or-later";
pub const GPGX_REPOSITORY: &str = "https://github.com/libretro/Genesis-Plus-GX";
pub const PSIV_REPOSITORY: &str = "https://github.com/TusanHomichi/PSIV";
pub const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
pub const RULE: &str =
    "==============================================================================";
const DASH_RULE: &str =
    "------------------------------------------------------------------------------";

/// Default kept-licenses directory (`rust/psiv-release/licenses`).
#[must_use]
pub fn kept_licenses_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("licenses")
}

#[derive(Debug, Clone)]
pub struct NoticeError(pub String);

impl Display for NoticeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for NoticeError {}

impl From<NoticeError> for ReleaseError {
    fn from(err: NoticeError) -> Self {
        Self(err.0)
    }
}

impl From<std::io::Error> for NoticeError {
    fn from(err: std::io::Error) -> Self {
        Self(err.to_string())
    }
}

impl From<ReleaseError> for NoticeError {
    fn from(err: ReleaseError) -> Self {
        Self(err.0)
    }
}

/// License texts, each written once and cited by its 1-based number.
#[derive(Debug, Default, Clone)]
pub struct Texts {
    pub entries: Vec<(String, String)>,
}

impl Texts {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cite(&mut self, title: &str, text: &str) -> usize {
        let cleaned = text.trim_matches('\n');
        for (idx, (_, known)) in self.entries.iter().enumerate() {
            if known == cleaned {
                return idx + 1;
            }
        }
        self.entries.push((title.to_owned(), cleaned.to_owned()));
        self.entries.len()
    }
}

fn cites(numbers: impl IntoIterator<Item = usize>) -> String {
    let uniq: BTreeSet<usize> = numbers.into_iter().collect();
    uniq.into_iter()
        .map(|n| format!("[{n}]"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Debug, Clone, Deserialize)]
pub struct GodotVersionInfo {
    pub major: Option<serde_json::Value>,
    pub minor: Option<serde_json::Value>,
    pub patch: Option<serde_json::Value>,
    pub status: Option<String>,
    pub string: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CopyrightPart {
    pub files: Vec<String>,
    pub copyright: Vec<String>,
    pub license: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CopyrightComponent {
    pub name: String,
    pub parts: Vec<CopyrightPart>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GodotRecords {
    #[serde(default)]
    pub version: Option<GodotVersionInfo>,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub copyright: Vec<CopyrightComponent>,
    #[serde(default)]
    pub licenses: BTreeMap<String, String>,
}

fn json_num_str(val: Option<&serde_json::Value>) -> String {
    match val {
        Some(serde_json::Value::Number(n)) => n.to_string(),
        Some(serde_json::Value::String(s)) => s.clone(),
        _ => "None".to_owned(),
    }
}

/// Format Godot's license and copyright records; rejects mismatched Godot versions.
pub fn godot_section(
    records: &GodotRecords,
    pinned: &str,
    texts: &mut Texts,
) -> Result<String, NoticeError> {
    let ver = records.version.as_ref().ok_or_else(|| {
        NoticeError(format!(
            "the Godot records are of no version, not the pinned {pinned}-stable"
        ))
    })?;
    let number = format!(
        "{}.{}.{}",
        json_num_str(ver.major.as_ref()),
        json_num_str(ver.minor.as_ref()),
        json_num_str(ver.patch.as_ref()),
    );
    let matches_ver = number == pinned || number == format!("{pinned}.0");
    if !matches_ver || ver.status.as_deref() != Some("stable") {
        let label = ver.string.as_deref().unwrap_or("of no version");
        return Err(NoticeError(format!(
            "the Godot records are {label}, not the pinned {pinned}-stable"
        )));
    }
    let ver_str = ver.string.as_deref().unwrap_or(pinned);
    let mut lines = vec![
        format!("Godot Engine {ver_str}, https://godotengine.org"),
        String::new(),
        records.license.trim_matches('\n').to_owned(),
        String::new(),
        "Godot contains these components; their licenses are cited by name below.".to_owned(),
        String::new(),
    ];
    for component in &records.copyright {
        lines.push(component.name.clone());
        for part in &component.parts {
            lines.push(format!("  Files: {}", part.files.join(", ")));
            for (idx, holder) in part.copyright.iter().enumerate() {
                let prefix = if idx == 0 { "Copyright:" } else { "          " };
                lines.push(format!("  {prefix} {holder}"));
            }
            lines.push(format!("  License: {}", part.license));
        }
        lines.push(String::new());
    }
    let cited: Vec<String> = records
        .licenses
        .iter()
        .map(|(name, text)| {
            let n = texts.cite(name, text);
            format!("{name} {}", cites([n]))
        })
        .collect();
    lines.push(format!("Godot's licenses: {}.", cited.join("; ")));
    Ok(lines.join("\n"))
}

/// Extract the pinned `COMMIT=<sha1>` from `oracle/build_core.sh`.
pub fn pinned_gpgx(script: &Path) -> Result<String, NoticeError> {
    let text = fs::read_to_string(script)?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("COMMIT=")
            && rest.len() == 40
            && rest.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
        {
            return Ok(rest.to_owned());
        }
    }
    Err(NoticeError(format!("{} pins no COMMIT", script.display())))
}

/// Nuked OPN2's notice, source link, and LGPL citation.
pub fn nuked_section(
    sound: &Path,
    commit: &str,
    psiv_commit: &str,
    kept_licenses: &Path,
    texts: &mut Texts,
) -> Result<String, NoticeError> {
    let source = sound.join(NUKED_NAMES[0]);
    if !source.is_file() {
        return Err(NoticeError(format!(
            "no {}; run oracle/build_core.sh --sources first",
            source.display()
        )));
    }
    let raw = fs::read_to_string(&source)?;
    let header = raw.find("/*").and_then(|start| {
        raw[start..]
            .find("*/")
            .map(|end| &raw[start..start + end + 2])
    });
    let Some(header) = header.filter(|h| h.contains("Nuked OPN2")) else {
        return Err(NoticeError(format!(
            "{} does not open with Nuked OPN2's notice",
            source.display()
        )));
    };
    let license_text = fs::read_to_string(kept_licenses.join(format!("{NUKED_LICENSE}.txt")))?;
    let cite = cites([texts.cite(NUKED_LICENSE, &license_text)]);
    Ok([
        "Nuked OPN2, the Yamaha YM3438 emulation, is compiled into the game's".to_owned(),
        format!("extension unchanged, from Genesis Plus GX commit {commit}"),
        format!("({GPGX_REPOSITORY}/tree/{commit}/core/sound). Its notice:"),
        String::new(),
        header.to_owned(),
        String::new(),
        format!(
            "License: {NUKED_LICENSE} {cite}. Its source, {}, is in",
            NUKED_NAMES.join(", ")
        ),
        format!("this archive's {NUKED_DIRECTORY} folder. To use a changed copy: PSIV's"),
        format!("complete source for this build is PSIV commit {psiv_commit}:"),
        format!("{PSIV_REPOSITORY}/tree/{psiv_commit}"),
        "Check out that revision and follow its docs/DEVELOPMENT.md to build".to_owned(),
        "the extension (including oracle/build_core.sh --sources), which compiles".to_owned(),
        "oracle/gpgx-src/core/sound/ym3438.c. Put your copy there, build, and".to_owned(),
        "replace this archive's extension with the one built.".to_owned(),
    ]
    .join("\n"))
}

pub fn copy_nuked(sound: &Path, out: &Path) -> Result<(), NoticeError> {
    let dir = out.join(NUKED_DIRECTORY);
    fs::create_dir_all(&dir)?;
    for name in NUKED_NAMES {
        fs::copy(sound.join(name), dir.join(name))?;
    }
    Ok(())
}

#[derive(Debug, Clone, Deserialize)]
pub struct MetadataTarget {
    #[serde(default)]
    pub kind: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MetadataPackage {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub targets: Vec<MetadataTarget>,
    pub manifest_path: String,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub license_file: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DepKind {
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NodeDep {
    pub pkg: String,
    #[serde(default)]
    pub dep_kinds: Vec<DepKind>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResolveNode {
    pub id: String,
    #[serde(default)]
    pub deps: Vec<NodeDep>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CargoResolve {
    #[serde(default)]
    pub nodes: Vec<ResolveNode>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CargoMetadata {
    pub packages: Vec<MetadataPackage>,
    pub workspace_members: Vec<String>,
    pub resolve: CargoResolve,
}

/// Run `cargo metadata --locked` across release target triples.
pub fn cargo_metadata(
    targets: &[&str],
    manifest: &Path,
    runner: &mut dyn FnMut(&CmdSpec) -> Result<crate::CmdOutput, crate::ExecError>,
) -> Result<CargoMetadata, NoticeError> {
    let mut args = vec![
        "metadata".to_owned(),
        "--locked".to_owned(),
        "--format-version".to_owned(),
        "1".to_owned(),
        "--manifest-path".to_owned(),
        manifest.to_string_lossy().into_owned(),
    ];
    for target in targets {
        args.push("--filter-platform".to_owned());
        args.push((*target).to_owned());
    }
    let spec = CmdSpec::new("cargo", args);
    let res = runner(&spec).map_err(|e| NoticeError(format!("cannot run cargo metadata: {e}")))?;
    if res.returncode != Some(0) {
        return Err(NoticeError(format!(
            "cargo metadata exited {}: {}",
            res.returncode
                .map_or_else(|| "unknown".to_owned(), |c| c.to_string()),
            res.stderr.trim()
        )));
    }
    serde_json::from_str(&res.stdout)
        .map_err(|e| NoticeError(format!("invalid cargo metadata JSON: {e}")))
}

/// Third-party crates linked by `roots` via normal non-proc-macro dependencies.
pub fn linked(
    metadata: &CargoMetadata,
    roots: &[&str],
) -> Result<Vec<MetadataPackage>, NoticeError> {
    let packages: BTreeMap<&str, &MetadataPackage> = metadata
        .packages
        .iter()
        .map(|p| (p.id.as_str(), p))
        .collect();
    let nodes: BTreeMap<&str, &ResolveNode> = metadata
        .resolve
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n))
        .collect();
    let members: BTreeSet<&str> = metadata
        .workspace_members
        .iter()
        .map(String::as_str)
        .collect();
    let mut by_name = BTreeMap::new();
    for member in &members {
        if let Some(pkg) = packages.get(member) {
            by_name.insert(pkg.name.as_str(), *member);
        }
    }
    let missing: Vec<&str> = roots
        .iter()
        .copied()
        .filter(|r| !by_name.contains_key(r))
        .collect();
    if !missing.is_empty() {
        return Err(NoticeError(format!(
            "the workspace has no {}",
            missing.join(", ")
        )));
    }
    let mut seen = BTreeSet::new();
    let mut pending: Vec<&str> = roots
        .iter()
        .filter_map(|r| by_name.get(r).copied())
        .collect();
    while let Some(current) = pending.pop() {
        if !seen.insert(current) {
            continue;
        }
        let Some(node) = nodes.get(current) else {
            continue;
        };
        for dep in &node.deps {
            let normal = dep.dep_kinds.iter().any(|k| k.kind.is_none());
            let Some(pkg) = packages.get(dep.pkg.as_str()) else {
                continue;
            };
            let is_macro = pkg
                .targets
                .iter()
                .any(|t| t.kind.iter().any(|k| k == "proc-macro"));
            if normal && !is_macro {
                pending.push(dep.pkg.as_str());
            }
        }
    }
    let mut third_party: Vec<MetadataPackage> = seen
        .into_iter()
        .filter(|id| !members.contains(id))
        .filter_map(|id| packages.get(id).copied().cloned())
        .collect();
    third_party.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.version.cmp(&b.version)));
    Ok(third_party)
}

fn is_license_filename(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    [
        "LICENSE",
        "LICENCE",
        "COPYING",
        "COPYRIGHT",
        "NOTICE",
        "UNLICENSE",
    ]
    .iter()
    .any(|prefix| upper.starts_with(prefix))
}

fn is_simple_spdx_id(token: &str) -> bool {
    !token.is_empty()
        && !token.starts_with('.')
        && !matches!(token, "AND" | "OR" | "WITH")
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'+'))
}

fn strip_matching_outer_parens(mut expr: &str) -> Option<&str> {
    loop {
        expr = expr.trim();
        if !expr.starts_with('(') {
            return Some(expr);
        }
        let mut depth = 0usize;
        let mut closes_at_end = false;
        let last = expr.len() - 1;
        for (idx, b) in expr.bytes().enumerate() {
            match b {
                b'(' => depth += 1,
                b')' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        if idx == last {
                            closes_at_end = true;
                        } else {
                            return Some(expr);
                        }
                    }
                }
                _ => {}
            }
        }
        if depth != 0 || !closes_at_end {
            return None;
        }
        expr = &expr[1..last];
    }
}

fn collect_spdx_or_alternatives<'a>(expr: &'a str, out: &mut Vec<&'a str>) -> Option<()> {
    let expr = strip_matching_outer_parens(expr)?;
    if expr.is_empty() {
        return None;
    }
    let bytes = expr.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.checked_sub(1)?,
            b'O' if depth == 0
                && i > 0
                && i + 2 < bytes.len()
                && bytes[i + 1] == b'R'
                && bytes[i - 1].is_ascii_whitespace()
                && bytes[i + 2].is_ascii_whitespace() =>
            {
                let segment = expr[start..i].trim();
                if segment.is_empty() {
                    return None;
                }
                parts.push(segment);
                start = i + 2;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    if !parts.is_empty() {
        let tail = expr[start..].trim();
        if tail.is_empty() {
            return None;
        }
        parts.push(tail);
        for part in parts {
            collect_spdx_or_alternatives(part, out)?;
        }
        return Some(());
    }
    if is_simple_spdx_id(expr) {
        out.push(expr);
    }
    Some(())
}

fn spdx_or_alternatives(expr: &str) -> Vec<&str> {
    let mut out = Vec::new();
    if collect_spdx_or_alternatives(expr, &mut out).is_some() {
        out
    } else {
        Vec::new()
    }
}

/// Collect a crate's shipped license files, or fall back to `kept/<spdx>.txt`
/// for a single SPDX identifier or any branch of a top-level SPDX `OR` expression.
pub fn crate_licenses(
    package: &MetadataPackage,
    kept: &Path,
) -> Result<Vec<(String, String)>, NoticeError> {
    let manifest = Path::new(&package.manifest_path);
    let directory = manifest.parent().unwrap_or_else(|| Path::new("."));
    let mut files = BTreeSet::new();
    if let Ok(entries) = fs::read_dir(directory) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
                && is_license_filename(name)
            {
                let resolved = path.canonicalize().unwrap_or(path);
                files.insert(resolved);
            }
        }
    }
    if let Some(lic_file) = package.license_file.as_deref().filter(|s| !s.is_empty()) {
        let p = directory.join(lic_file);
        files.insert(p.canonicalize().unwrap_or(p));
    }
    if !files.is_empty() {
        let mut out = Vec::with_capacity(files.len());
        for path in files {
            let title = path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let raw = fs::read(&path)?;
            let text = String::from_utf8_lossy(&raw).into_owned();
            out.push((title, text));
        }
        return Ok(out);
    }
    let license_id = package.license.as_deref().unwrap_or("");
    for alternative in spdx_or_alternatives(license_id) {
        let candidate = kept.join(format!("{alternative}.txt"));
        if candidate.is_file() {
            let text = fs::read_to_string(&candidate)?;
            return Ok(vec![(alternative.to_owned(), text)]);
        }
    }
    let label = if license_id.is_empty() {
        "none"
    } else {
        license_id
    };
    Err(NoticeError(format!(
        "{} {} ships no license file and its license, {}, has no text in {}",
        package.name,
        package.version,
        label,
        kept.display()
    )))
}

#[must_use]
pub fn crate_source(package: &MetadataPackage) -> String {
    let source = package.source.as_deref().unwrap_or("");
    let where_str = if source == CRATES_IO {
        format!(
            "https://crates.io/crates/{}/{}",
            package.name, package.version
        )
    } else {
        source.to_owned()
    };
    match package.repository.as_deref() {
        Some(repo) if !repo.is_empty() => format!("{where_str} (repository {repo})"),
        _ => where_str,
    }
}

pub fn rust_section(
    metadata: &CargoMetadata,
    roots: &[&str],
    rustc: &str,
    sysroot: &Path,
    kept_licenses: &Path,
    texts: &mut Texts,
) -> Result<String, NoticeError> {
    let mut lines = vec![
        "These Rust crates are linked into the extension and psiv-pack,".to_owned(),
        "unchanged; each archive holds the ones its platform uses.".to_owned(),
        String::new(),
    ];
    for package in linked(metadata, roots)? {
        let mut numbers = Vec::new();
        for (title, text) in crate_licenses(&package, kept_licenses)? {
            numbers.push(texts.cite(&title, &text));
        }
        lines.push(format!("{} {}", package.name, package.version));
        let lic = package.license.as_deref().unwrap_or("see its files");
        lines.push(format!("  License: {lic} {}", cites(numbers)));
        lines.push(format!("  Source: {}", crate_source(&package)));
        lines.push(String::new());
    }
    let standard = sysroot.join("share/doc/rust/licenses");
    let mut std_numbers = Vec::new();
    for name in ["MIT", "Apache-2.0"] {
        let p = standard.join(format!("{name}.txt"));
        let text = fs::read_to_string(&p).map_err(|e| {
            NoticeError(format!(
                "the Rust toolchain's license texts are missing: {e}"
            ))
        })?;
        std_numbers.push(texts.cite(name, &text));
    }
    lines.push(format!(
        "The Rust Standard Library, {rustc}, is linked into both. Copyrights in"
    ));
    lines.push("it are retained by their contributors (The Rust Project), and it is".to_owned());
    lines.push(
        "licensed under the MIT License or the Apache License 2.0, at your option".to_owned(),
    );
    lines.push(format!(
        "{}: https://www.rust-lang.org/policies/licenses",
        cites(std_numbers)
    ));
    Ok(lines.join("\n"))
}

pub fn toolchain(rust_dir: &Path, runner: Runner<'_>) -> Result<(String, PathBuf), NoticeError> {
    let rustc_ver = runner(&CmdSpec::new("rustc", ["--version"]).with_cwd(rust_dir))?;
    let sysroot = runner(&CmdSpec::new("rustc", ["--print", "sysroot"]).with_cwd(rust_dir))?;
    Ok((
        rustc_ver.stdout.trim().to_owned(),
        PathBuf::from(sysroot.stdout.trim()),
    ))
}

#[must_use]
pub fn render(sections: &[(&str, String)], texts: &Texts) -> String {
    let mut lines = vec![
        "PSIV third-party notices".to_owned(),
        String::new(),
        "PSIV's own code is under the MIT License, in LICENSE.txt. The game and".to_owned(),
        "its pack builder, psiv-pack, also contain the third-party software".to_owned(),
        "below, each under its own license. Bracketed numbers cite the license".to_owned(),
        "texts at the end.".to_owned(),
        String::new(),
    ];
    for (idx, (title, body)) in sections.iter().enumerate() {
        lines.push(RULE.to_owned());
        lines.push(format!("{}. {title}", idx + 1));
        lines.push(RULE.to_owned());
        lines.push(String::new());
        lines.push(body.clone());
        lines.push(String::new());
    }
    lines.push(RULE.to_owned());
    lines.push(format!("{}. License texts", sections.len() + 1));
    lines.push(RULE.to_owned());
    lines.push(String::new());
    for (idx, (title, text)) in texts.entries.iter().enumerate() {
        lines.push(format!("[{}] {title}", idx + 1));
        lines.push(DASH_RULE.to_owned());
        lines.push(text.clone());
        lines.push(String::new());
    }
    lines.join("\n")
}

/// Optional overrides for deterministic tests of [`write_notices`].
#[derive(Debug, Default)]
pub struct WriteNoticesOptions<'a> {
    pub targets: &'a [&'a str],
    pub roots: &'a [&'a str],
    pub pinned: &'a str,
    pub metadata: Option<CargoMetadata>,
    pub rust_toolchain: Option<(String, PathBuf)>,
    pub sound: Option<&'a Path>,
    pub commit: Option<&'a str>,
    pub psiv_commit: Option<&'a str>,
    pub gpgx_script: Option<&'a Path>,
    pub kept_licenses: Option<&'a Path>,
}

/// Write `THIRD-PARTY-NOTICES.txt` and `nuked-opn2/{ym3438.c,ym3438.h}` into `out`.
pub fn write_notices(
    godot_json: &Path,
    out: &Path,
    opts: WriteNoticesOptions<'_>,
) -> Result<Vec<PathBuf>, NoticeError> {
    let root = psiv_testkit::repo_root();
    let records_text = fs::read_to_string(godot_json)?;
    let records: GodotRecords = serde_json::from_str(&records_text)
        .map_err(|e| NoticeError(format!("invalid godot.json: {e}")))?;

    let psiv_commit = match opts.psiv_commit {
        Some(c) => c.to_owned(),
        None => {
            let res = system_capture(&CmdSpec::new("git", ["rev-parse", "HEAD"]).with_cwd(&root))
                .map_err(|_| {
                NoticeError(
                    "cannot identify the PSIV source revision with git rev-parse HEAD".to_owned(),
                )
            })?;
            if res.returncode != Some(0) {
                return Err(NoticeError(
                    "cannot identify the PSIV source revision with git rev-parse HEAD".to_owned(),
                ));
            }
            res.stdout.trim().to_owned()
        }
    };
    if psiv_commit.len() != 40
        || !psiv_commit
            .chars()
            .all(|c| matches!(c, '0'..='9' | 'a'..='f'))
    {
        return Err(NoticeError(
            "the PSIV source revision must be a full commit hash".to_owned(),
        ));
    }

    let kept_owned = kept_licenses_dir();
    let kept = opts.kept_licenses.unwrap_or(&kept_owned);
    let sound_owned = root.join("oracle/gpgx-src/core/sound");
    let sound = opts.sound.unwrap_or(&sound_owned);
    let script_owned = root.join("oracle/build_core.sh");
    let gpgx_commit = match opts.commit {
        Some(c) => c.to_owned(),
        None => pinned_gpgx(opts.gpgx_script.unwrap_or(&script_owned))?,
    };
    let metadata = match opts.metadata {
        Some(m) => m,
        None => cargo_metadata(
            opts.targets,
            &root.join("rust/Cargo.toml"),
            &mut system_capture,
        )?,
    };
    let (rustc, sysroot) = match opts.rust_toolchain {
        Some(r) => r,
        None => toolchain(&root.join("rust"), &mut crate::system_run)?,
    };

    let mut texts = Texts::new();
    let godot_sec = godot_section(&records, opts.pinned, &mut texts)?;
    let nuked_sec = nuked_section(sound, &gpgx_commit, &psiv_commit, kept, &mut texts)?;
    let rust_sec = rust_section(&metadata, opts.roots, &rustc, &sysroot, kept, &mut texts)?;

    let body = render(
        &[
            ("Godot Engine", godot_sec),
            ("Nuked OPN2", nuked_sec),
            ("Rust", rust_sec),
        ],
        &texts,
    );
    fs::create_dir_all(out)?;
    fs::write(out.join(NOTICES), body)?;
    copy_nuked(sound, out)?;
    Ok(FILES.iter().map(|name| out.join(name)).collect())
}

/// High-level `psiv-release notices` wrapper reading `.godot-version`.
pub fn notices_cmd(godot_json: &Path, out: &Path) -> Result<Vec<PathBuf>, ReleaseError> {
    let root = psiv_testkit::repo_root();
    let pinned = godot::required_version(&root.join(".godot-version"))?;
    let targets: Vec<&str> = crate::PLATFORMS
        .iter()
        .flat_map(|p| p.targets.iter().copied())
        .collect();
    let roots = [crate::EXTENSION_PACKAGE, crate::BUILDER_PACKAGE];
    Ok(write_notices(
        godot_json,
        out,
        WriteNoticesOptions {
            targets: &targets,
            roots: &roots,
            pinned: &pinned,
            ..WriteNoticesOptions::default()
        },
    )?)
}
