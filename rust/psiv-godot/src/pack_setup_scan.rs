//! Pure ROM candidate scanning, Steam Deck / Game Mode dialog policy, and
//! responsive layout metrics for [`super::PackSetup`].

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use psiv_pack::rom::{EXPECTED_SHA256, sha256};

/// Exact byte length of the unheadered US retail Phantasy Star IV ROM (3 MiB).
pub(crate) const RETAIL_ROM_BYTES: u64 = 3_145_728;

/// Case-insensitive file extensions scanned for Genesis / Mega Drive ROMs.
pub(crate) const ROM_EXTENSIONS: [&str; 5] = ["bin", "md", "gen", "rom", "smd"];

/// A verified US retail ROM image discovered on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RomCandidate {
    pub(crate) path: PathBuf,
    pub(crate) file_name: String,
}

/// Ordered, deduplicated directories searched for a retail ROM on first run:
/// `<exe_dir>/roms/`, `<exe_dir>/`, and `<data_root>/roms/`.
pub(crate) fn rom_search_dirs(exe_dir: Option<&Path>, data_root: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push_unique = |dir: PathBuf| {
        let key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if seen.insert(key) {
            dirs.push(dir);
        }
    };
    if let Some(dir) = exe_dir {
        push_unique(dir.join("roms"));
        push_unique(dir.to_path_buf());
    }
    push_unique(data_root.join("roms"));
    dirs
}

/// Returns true if `path` ends in one of [`ROM_EXTENSIONS`] (case-insensitive).
pub(crate) fn has_rom_extension(path: &Path) -> bool {
    path.extension().and_then(OsStr::to_str).is_some_and(|ext| {
        ROM_EXTENSIONS
            .iter()
            .any(|allowed| ext.eq_ignore_ascii_case(allowed))
    })
}

/// Scans `dirs` for verified US retail ROM images using a fast byte-size check
/// (`3_145_728` bytes) before hashing with SHA-256.
pub(crate) fn scan_rom_candidates(dirs: &[PathBuf]) -> Vec<RomCandidate> {
    scan_rom_candidates_with(dirs, RETAIL_ROM_BYTES, EXPECTED_SHA256)
}

/// Parameterized scanner so unit tests can exercise size filtering, SHA-256
/// verification, extension matching, and deduplication without retail ROM bytes.
pub(crate) fn scan_rom_candidates_with(
    dirs: &[PathBuf],
    expected_size: u64,
    expected_sha256: &str,
) -> Vec<RomCandidate> {
    let mut seen = BTreeSet::new();
    let mut found = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !has_rom_extension(&path) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if !meta.is_file() || meta.len() != expected_size {
                continue;
            }
            let dedup_key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen.insert(dedup_key) {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if bytes.len() as u64 != expected_size {
                continue;
            }
            if sha256(&bytes) != expected_sha256 {
                continue;
            }
            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            found.push(RomCandidate { path, file_name });
        }
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

fn env_flag_enabled(value: Option<&OsStr>) -> bool {
    let Some(raw) = value.and_then(OsStr::to_str) else {
        return false;
    };
    let trimmed = raw.trim();
    trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
}

/// Whether `PackSetup` should use the native OS file dialog rather than Godot's
/// in-app controller-friendly `FileDialog`.
///
/// Forces Godot's in-app `FileDialog` under Steam Deck / Steam Gamepad UI
/// (`SteamDeck=1` or `SteamGamepadUI=1`) or whenever the display server does
/// not support native file dialogs.
pub(crate) fn should_use_native_dialog(
    steam_deck: Option<&OsStr>,
    steam_gamepad_ui: Option<&OsStr>,
    platform_supports_native: bool,
) -> bool {
    platform_supports_native && !env_flag_enabled(steam_deck) && !env_flag_enabled(steam_gamepad_ui)
}

/// Responsive layout dimensions keeping `PackSetup` inside `640x448` without
/// horizontal overflow while still expanding comfortably on larger viewports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SetupLayoutMetrics {
    pub(crate) outer_margin: i32,
    pub(crate) panel_pad_x: f32,
    pub(crate) panel_pad_y: f32,
    pub(crate) column_width: f32,
    pub(crate) progress_width: f32,
    pub(crate) compact: bool,
}

impl SetupLayoutMetrics {
    pub(crate) fn for_viewport(viewport_w: f32, viewport_h: f32) -> Self {
        let vw = viewport_w.max(320.0);
        let vh = viewport_h.max(240.0);
        let compact = vw <= 760.0 || vh <= 520.0;
        let outer_margin = if compact { 12 } else { 24 };
        let panel_pad_x = if compact { 20.0 } else { 36.0 };
        let panel_pad_y = if compact { 14.0 } else { 24.0 };
        let max_column = (vw - 2.0 * outer_margin as f32 - 2.0 * panel_pad_x).max(260.0);
        let column_width = max_column.min(680.0);
        let progress_width = (column_width - 24.0).clamp(220.0, 420.0);
        Self {
            outer_margin,
            panel_pad_x,
            panel_pad_y,
            column_width,
            progress_width,
            compact,
        }
    }

    #[cfg(test)]
    pub(crate) fn total_width(self) -> f32 {
        self.column_width + 2.0 * self.panel_pad_x + 2.0 * self.outer_margin as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rom_scanner_filters_by_extension_size_sha256_and_deduplicates() {
        let scratch = psiv_testkit::scratch_dir("rom-scan");
        let exe_dir = scratch.join("app");
        let exe_roms = exe_dir.join("roms");
        let data_root = scratch.join("data");
        let data_roms = data_root.join("roms");
        std::fs::create_dir_all(&exe_roms).unwrap();
        std::fs::create_dir_all(&data_roms).unwrap();

        let good_bytes = b"verified-psiv-test-rom-image";
        let good_sha = sha256(good_bytes);
        let expected_size = good_bytes.len() as u64;

        // Valid extensions matching size and hash.
        let match_md = exe_roms.join("psiv_us.MD");
        let match_rom = data_roms.join("backup.rom");
        std::fs::write(&match_md, good_bytes).unwrap();
        std::fs::write(&match_rom, good_bytes).unwrap();

        // Rejected: wrong extension, wrong size, wrong hash.
        std::fs::write(exe_roms.join("readme.txt"), good_bytes).unwrap();
        std::fs::write(exe_roms.join("short.bin"), b"tiny").unwrap();
        std::fs::write(
            exe_dir.join("wrong_hash.gen"),
            b"XXXXXXXXXXXXXXXXXXXXXXXXXXXX",
        )
        .unwrap();

        let dirs = rom_search_dirs(Some(&exe_dir), &data_root);
        assert_eq!(
            dirs,
            vec![exe_roms.clone(), exe_dir.clone(), data_roms.clone()]
        );

        // Duplicate directory in scan list still yields each file once.
        let mut with_dup = dirs.clone();
        with_dup.push(exe_roms.clone());
        let found = scan_rom_candidates_with(&with_dup, expected_size, &good_sha);
        assert_eq!(found.len(), 2);
        let names: Vec<&str> = found.iter().map(|c| c.file_name.as_str()).collect();
        assert!(names.contains(&"psiv_us.MD"), "{names:?}");
        assert!(names.contains(&"backup.rom"), "{names:?}");

        // Default retail scanner rejects small synthetic files cleanly.
        assert!(scan_rom_candidates(&dirs).is_empty());
    }

    #[test]
    fn steam_deck_and_gamepad_ui_disable_native_file_dialog() {
        assert!(should_use_native_dialog(None, None, true));
        assert!(!should_use_native_dialog(None, None, false));
        assert!(!should_use_native_dialog(Some(OsStr::new("1")), None, true));
        assert!(!should_use_native_dialog(None, Some(OsStr::new("1")), true));
        assert!(!should_use_native_dialog(
            Some(OsStr::new("true")),
            None,
            true
        ));
        assert!(should_use_native_dialog(
            Some(OsStr::new("0")),
            Some(OsStr::new("0")),
            true
        ));
    }

    #[test]
    fn setup_layout_fits_inside_640x448_without_horizontal_overflow() {
        let small = SetupLayoutMetrics::for_viewport(640.0, 448.0);
        assert!(small.compact);
        assert!(
            small.total_width() <= 640.0,
            "total_width {} exceeded 640",
            small.total_width()
        );
        assert!(small.progress_width <= small.column_width);

        let hd = SetupLayoutMetrics::for_viewport(1280.0, 720.0);
        assert!(!hd.compact);
        assert!(hd.total_width() <= 1280.0);
        assert_eq!(hd.column_width, 680.0);
    }
}
