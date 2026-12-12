//! Replaying a capture from another directory must leave its log hash unchanged.
//! Exercise the real basename helper and inspect the two calls that use it,
//! without starting the emulator or opening a ROM.

use std::fs;
use std::io::ErrorKind;
use std::process::Command;

use psiv_testkit::{repo_root, scratch_dir};

use crate::lex::{Class, c};

const PROBE: &str = r#"
#include <stdio.h>
#include <string.h>
#include "oracle/host/provenance.h"

int main(int argc, char **argv)
{
    if (argc < 2 || strcmp(argv[1], "basename"))
        return 2;
    for (int i = 2; i < argc; i++)
        printf("%s\n", path_basename(argv[i]));
    return 0;
}
"#;

#[test]
fn the_hosts_basename_drops_every_directory() {
    let paths = [
        (
            "build/forced/helex/forced_5E_attack.tape",
            "forced_5E_attack.tape",
        ),
        (
            "/tmp/somewhere/else/forced_53_attack.tape",
            "forced_53_attack.tape",
        ),
        ("forced_37_attack.tape", "forced_37_attack.tape"),
        (
            "./nested/dir/forced_5E_attack_d5.tape",
            "forced_5E_attack_d5.tape",
        ),
        (
            "build/lane-evidence/f94/forced_5E_attack.tape",
            "forced_5E_attack.tape",
        ),
        (
            "/home/example/PSIV/Phantasy Star IV (USA).md",
            "Phantasy Star IV (USA).md",
        ),
    ];
    let dir = scratch_dir("provenance-probe");
    let source = dir.join("probe.c");
    let binary = dir.join(format!("probe{}", std::env::consts::EXE_SUFFIX));
    fs::write(&source, PROBE).expect("write provenance probe");
    let built = ["cc", "gcc", "clang"]
        .into_iter()
        .find_map(|compiler| {
            match Command::new(compiler)
                .current_dir(repo_root())
                .args(["-O0", "-Wall", "-Wextra", "-I", "."])
                .arg("-o")
                .arg(&binary)
                .arg(&source)
                .output()
            {
                Err(error) if error.kind() == ErrorKind::NotFound => None,
                result => Some(result.expect("run C compiler")),
            }
        })
        .expect("need cc, gcc or clang for the provenance probe");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );

    let output = Command::new(binary)
        .arg("basename")
        .args(paths.map(|(path, _)| path))
        .output()
        .expect("run provenance probe");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Keep spaces inside the ROM name.
    let names = String::from_utf8(output.stdout).expect("UTF-8 basenames");
    assert_eq!(
        names.lines().collect::<Vec<_>>(),
        paths.map(|(_, name)| name)
    );
}

/// Find the format as a C string literal so a commented-out call cannot pass.
fn log_arguments<'a>(source: &'a str, format: &str, end: &str) -> &'a str {
    let spans = c::spans(source).expect("lex oracle host");
    let mut formats = spans
        .iter()
        .filter(|s| s.class == Class::Str && s.text == format);
    let literal = formats.next().unwrap_or_else(|| panic!("missing {format}"));
    assert!(formats.next().is_none(), "duplicate {format}");
    let before = &source[..literal.offset - 1];
    assert_eq!(
        before.trim_end().lines().next_back().unwrap().trim(),
        "fprintf(out,"
    );
    let after = &source[literal.offset + format.len() + 1..];
    let args = after
        .trim_start()
        .strip_prefix(',')
        .expect("arguments after format");
    args.split_once(end)
        .expect("end of provenance arguments")
        .0
        .trim()
}

fn check_provenance(format: &str, end: &str, expected: &str, full_path: &str) {
    let source = fs::read_to_string(repo_root().join("oracle/host/psiv_oracle.c"))
        .expect("read oracle host");
    assert_eq!(log_arguments(&source, format, end), expected);

    let broken = source.replace(expected, full_path);
    assert_ne!(log_arguments(&broken, format, end), expected);
}

#[test]
fn the_host_names_the_tape_by_basename_in_the_log() {
    check_provenance(
        r"# tape=%s steps=%d frames=%llu\n",
        ",",
        "path_basename(tape_path)",
        "tape_path",
    );
}

#[test]
fn the_host_names_the_rom_by_basename_in_the_log() {
    check_provenance(
        r"# rom=%s size=%zu\n",
        ");",
        "path_basename(rom_path), rom_size",
        "rom_path, rom_size",
    );
}
