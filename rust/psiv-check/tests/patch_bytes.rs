//! Fresh core patches keep their exact upstream bytes through Git staging.
//!
//! The repository's `.gitattributes` disables text conversion for
//! `oracle/patches/*.patch`; removing that rule makes Git normalize the
//! mixed-LF/CRLF synthetic patch.

mod common;

use std::fs;

use common::Repo;

const RAW_PATCH: &[u8] = b"--- a/probe.c\n+++ b/probe.c\n@@ -1 +1 @@\n-old\r\n+new\r\n";
const RELATIVE: &str = "oracle/patches/probe.patch";

fn staged_patch(attributes: &str) -> Vec<u8> {
    let repo = Repo::new("patch bytes");
    repo.write(".gitattributes", attributes);
    repo.write(RELATIVE, RAW_PATCH);
    repo.git(&["add", RELATIVE]);

    repo.git_bytes(&["show", &format!(":{RELATIVE}")])
}

fn repository_attributes() -> String {
    let path = psiv_testkit::repo_root().join(".gitattributes");
    fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

#[test]
fn new_core_patches_keep_their_exact_upstream_bytes() {
    assert_eq!(staged_patch(&repository_attributes()), RAW_PATCH);
}

#[test]
fn negative_control_normalization_changes_the_patch_payload() {
    let attributes = repository_attributes();
    let attributes = attributes
        .lines()
        .filter(|line| !line.starts_with("oracle/patches/"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_ne!(staged_patch(&attributes), RAW_PATCH);
}
