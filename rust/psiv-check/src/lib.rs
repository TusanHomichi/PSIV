//! The repository's own checks: documentation (links, anchors, command
//! paths, YAML blocks, run records, lane names, home paths and pinned
//! versions), the feature map and the guides' serial form, the Godot
//! launch paths, download pins and the flake's reading of them, the paths tracked code
//! names, retail citations against the local disassembly, cartridge tables
//! and tiles, the event census against the local ROM, and the file-size rule.
//! Its tests also hold flake.nix's Python checks to the test files they
//! execute (`flake_coverage`).
//!
//! Each check reads the files of the change (`repo_files`) and reports one
//! problem per line, `path:line: message`, in a deterministic order however
//! many threads read the files.

use std::path::Path;

pub mod candidate;
pub mod citations;
pub mod docs;
pub mod event_census;
pub mod feature_map;
pub mod flake_coverage;
pub mod float_guard;
pub mod gate_docs;
mod godot_launch;
pub mod godot_pins;
pub mod issues;
mod lanes;
mod lex;
mod markdown;
#[cfg(test)]
mod oracle_force_battle_provenance;
mod pack_tests;
mod parallel;
pub mod paths;
mod prose;
mod records;
pub mod repo_files;
pub mod rom_tables;
mod shell;
pub mod size;
mod text;

/// This file: present only in the tree this crate ships in.
pub const OWN_SOURCE: &str = "rust/psiv-check/src/lib.rs";

/// Whether `root` is the repository this crate ships in. The exemption
/// tables (`paths::EXEMPT`, `lanes::LANE_NAME_EXEMPT`) describe that tree, so
/// a stale entry is a problem there and nowhere else: any other tree, such as
/// a test's throwaway repository, would fail every entry.
pub fn is_own_tree(root: &Path) -> bool {
    root.join(OWN_SOURCE).is_file()
}

/// What a check found: its problems, then its summary lines.
#[derive(Debug, Default)]
pub struct Report {
    pub problems: Vec<String>,
    pub summary: Vec<String>,
}

impl Report {
    /// Every line to print, the problems first.
    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.problems
            .iter()
            .chain(&self.summary)
            .map(String::as_str)
    }
}

/// The documentation check at `root` over `files`: the Markdown and lane-name
/// rules, the code paths, Python Git ownership, the citations (against `disasm`, default the local
/// disassembly), the cartridge tables (against `pack`, default the local
/// runtime pack), the feature map with the guides' serial form, the Godot
/// download pins, the gate documentation agreement, and the event census
/// (against the local ROM). Err when the pack's enemy table cannot be read.
pub fn docs_report(
    root: &Path,
    files: &[String],
    disasm: Option<&Path>,
    pack: Option<&Path>,
) -> Result<Report, String> {
    let own = is_own_tree(root);
    let (mut problems, counts) = docs::check_tree(root, files, own);
    let (path_problems, code_paths) = paths::check(root, files, None, own);
    problems.extend(path_problems);
    problems.extend(repo_files::python_git_owners(root, files));
    let (citation_problems, citations) = citations::run(root, disasm, files);
    problems.extend(citation_problems);
    let (table_problems, tables) = rom_tables::run(root, pack, files)?;
    problems.extend(table_problems);
    let pack_report = pack_tests::check(root, files);
    problems.extend(pack_report.problems);
    let map_report = feature_map::report(root, files, own);
    problems.extend(map_report.problems);
    if own {
        problems.extend(godot_launch::check(root, files));
    }
    let pins_report = godot_pins::report(root, own);
    problems.extend(pins_report.problems);
    let gate_report = gate_docs::report(root, own);
    problems.extend(gate_report.problems);
    let census = event_census::report(root, &event_census::Paths::new(root, None, disasm), own);
    problems.extend(census.problems);
    let checked = format!(
        "checked {} files, {} links, {} anchors, {} command paths, {} yaml blocks, {code_paths} code paths; {} problem(s)",
        counts.files,
        counts.links,
        counts.anchors,
        counts.command_paths,
        counts.yaml_blocks,
        problems.len()
    );
    let mut summary = vec![citations, tables];
    summary.extend(pack_report.summary);
    summary.extend(map_report.summary);
    summary.extend(pins_report.summary);
    summary.extend(gate_report.summary);
    summary.extend(census.summary);
    summary.push(checked);
    Ok(Report { problems, summary })
}

/// The file-size rule at `root` over `files`.
pub fn size_report(root: &Path, files: &[String]) -> Report {
    let (problems, counts) = size::check(root, files);
    let summary = vec![size::summary(&counts, problems.len())];
    Report { problems, summary }
}

/// The source-level float guard at `root`. Fails closed if any retail crate
/// is present without all three, and skips only in docs-only test trees.
pub fn float_report(root: &Path) -> Result<Report, String> {
    let has_retail_crates = is_own_tree(root)
        || float_guard::CRATES
            .iter()
            .any(|name| root.join("rust").join(name).exists());
    if !has_retail_crates {
        return Ok(Report {
            problems: Vec::new(),
            summary: vec!["float guard: skipped (no retail crates)".to_owned()],
        });
    }
    float_guard::report(root)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn repository() -> PathBuf {
        psiv_testkit::repo_root()
    }

    #[test]
    fn the_own_tree_marker_is_this_file() {
        let marker = std::fs::read(repository().join(OWN_SOURCE)).unwrap_or_default();
        assert_eq!(marker, include_bytes!("lib.rs"));
        assert!(is_own_tree(&repository()));
    }

    #[test]
    fn exemption_owners_name_their_own_files() {
        assert_eq!(
            std::fs::read(repository().join(paths::SOURCE)).unwrap_or_default(),
            include_bytes!("paths/mod.rs")
        );
        assert_eq!(
            std::fs::read(repository().join(lanes::SOURCE)).unwrap_or_default(),
            include_bytes!("lanes.rs")
        );
        assert_eq!(
            std::fs::read(repository().join(feature_map::serial::SOURCE)).unwrap_or_default(),
            include_bytes!("feature_map/serial.rs")
        );
    }
}
