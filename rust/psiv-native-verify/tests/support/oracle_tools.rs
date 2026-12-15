//! Exercise direct oracle management with synthetic host sources and a monitored PATH.

use std::path::{Path, PathBuf};
use std::{env, fs};

use psiv_oracle::host_binary::{DEFAULT_HOST_DIR_REL, SOURCES};

use super::write_executable;

pub(super) fn populate_synthetic_host_sources(repo_root: &Path) -> PathBuf {
    let host_dir = repo_root.join(DEFAULT_HOST_DIR_REL);
    fs::create_dir_all(&host_dir).expect("create synthetic oracle/host");
    for source in SOURCES {
        fs::write(host_dir.join(source), format!("/* synthetic {source} */\n"))
            .expect("write synthetic host source");
    }
    host_dir
}

/// Keep the test environment's Git and shell utilities (including in Nix).
/// Intercept both Python names, Cargo and the retired subprocess route.
pub(super) fn install_forbidden_tool_traps(dir: &Path) -> (PathBuf, PathBuf) {
    let bin = dir.join("trap-bin");
    for tool in ["python", "python3", "cargo", "psiv-oracle"] {
        write_executable(
            &bin.join(tool),
            r#"#!/bin/sh
printf '%s %s\n' "${0##*/}" "$*" >> "${0%/*}/forbidden-tools.log"
exit 99
"#,
        );
    }
    let log = bin.join("forbidden-tools.log");
    (bin, log)
}

pub(super) fn guarded_path(trap_bin: &Path) -> String {
    let path = env::var_os("PATH").expect("test PATH");
    let dirs = std::iter::once(trap_bin.to_owned()).chain(env::split_paths(&path));
    env::join_paths(dirs)
        .expect("join test PATH")
        .into_string()
        .expect("UTF-8 test PATH")
}

pub(super) fn assert_no_forbidden_tools(trap_log: &Path) {
    assert!(
        !trap_log.exists(),
        "forbidden tool invoked: {}",
        fs::read_to_string(trap_log).unwrap_or_default()
    );
}
