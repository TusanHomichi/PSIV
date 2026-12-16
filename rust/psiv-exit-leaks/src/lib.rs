//! Godot's own reports, at exit, of what it could not free: the one check
//! every native verifier applies to a Godot run's output (#123).
//!
//! Godot 4.7.1 prints them from `ObjectDB::cleanup` ("1 ObjectDB instance was
//! leaked at exit", "N ObjectDB instances were leaked at exit", and under
//! `--verbose` one "Leaked instance: Class:id" each), `ResourceCache::clear`
//! ("N resources still in use at exit", "Resource still in use: path
//! (Class)"), `RID_Alloc` ("N RID allocations of type 'T' were leaked at
//! exit") and `PagedAllocator` ("Pages in use exist at exit"). They name no
//! particular class, so any one of them fails a run. StringName's "unclaimed
//! string names at exit" is left out: it prints only under `--verbose`, about
//! names, not objects.
//!
//! The native verifier uses this crate for captures and standalone log scans.
//! The census in tests/census.rs checks the launch sites.

use std::fs;
use std::io;
use std::path::Path;

/// The phrases, one per report form above, that mark a line as a leak report.
pub const REPORT_MARKS: [&str; 5] = [
    "leaked at exit",
    "Leaked instance: ",
    "still in use at exit",
    "Resource still in use: ",
    "Pages in use exist at exit",
];

/// Whether `line` is one of Godot's leak reports at exit.
pub fn is_exit_leak(line: &str) -> bool {
    REPORT_MARKS.iter().any(|mark| line.contains(mark))
}

/// The lines of a Godot run's output that report a leak at exit, trimmed, in
/// order; none for a clean exit.
pub fn exit_leaks(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| is_exit_leak(line))
        .map(|line| line.trim().to_owned())
        .collect()
}

/// `exit_leaks` over each of a run's logs that exists (its captured stdout and
/// stderr, its `--log-file`), each line once, in the order first seen. Godot
/// writes its report both to stderr and to its log file, so the same line in
/// two logs is one report. A log that was never written (nothing at its path,
/// or a directory) is skipped; one that cannot be examined or read is an
/// error, not a clean run. Bytes that are not UTF-8 are replaced, never
/// refused.
pub fn logged_exit_leaks<P: AsRef<Path>>(logs: &[P]) -> io::Result<Vec<String>> {
    logged_exit_leaks_with(logs, |path| fs::read(path))
}

/// Apply the same file selection and deduplication to logs read under the
/// caller's cancellation policy. An interrupted read must return an error.
pub fn logged_exit_leaks_with<P: AsRef<Path>>(
    logs: &[P],
    mut read: impl FnMut(&Path) -> io::Result<Vec<u8>>,
) -> io::Result<Vec<String>> {
    let mut found: Vec<String> = Vec::new();
    for log in logs {
        let path = log.as_ref();
        match fs::metadata(path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        let bytes = read(path)?;
        for line in exit_leaks(&String::from_utf8_lossy(&bytes)) {
            if !found.contains(&line) {
                found.push(line);
            }
        }
    }
    Ok(found)
}
