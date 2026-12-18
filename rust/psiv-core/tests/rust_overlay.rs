//! PSIV owns the manifest input that supplies its pinned Rust toolchain.
//! Nix evaluation checks availability; this contract prevents lock maintenance
//! from dropping the explicit revision pin. Runs without local assets.

use serde_json::Value;

const FLAKE: &str = include_str!("../../../flake.nix");
const LOCK: &str = include_str!("../../../flake.lock");
const DECLARATION: &str = "url = \"git+https://github.com/oxalica/rust-overlay?";

fn assert_owned(flake: &str, lock: &Value) {
    let url = flake
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            trimmed
                .starts_with(DECLARATION)
                .then(|| trimmed.strip_prefix("url = \""))
                .flatten()
        })
        .and_then(|value| value.split_once('"'))
        .map(|(url, _)| url)
        .expect("PSIV must pin rust-overlay by explicit rev");
    let revision = url
        .split_once('?')
        .into_iter()
        .flat_map(|(_, query)| query.split('&'))
        .find_map(|parameter| parameter.strip_prefix("rev="))
        .expect("the overlay pin must specify rev=");
    assert_eq!(revision.len(), 40);
    assert!(
        revision
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    let nodes = &lock["nodes"];
    let root = lock["root"].as_str().expect("lock root");
    let overlay = nodes[root]["inputs"]["rust-overlay"]
        .as_str()
        .expect("root rust-overlay input");
    let overlay = &nodes[overlay];
    assert_eq!(overlay["original"]["rev"], revision);
    assert_eq!(overlay["locked"]["rev"], revision);
    assert_eq!(overlay["inputs"]["nixpkgs"], serde_json::json!(["nixpkgs"]));
}

#[test]
fn psiv_owns_the_overlay_revision() {
    assert_owned(FLAKE, &serde_json::from_str(LOCK).unwrap());
}

#[test]
fn negative_control_an_unpinned_overlay_is_rejected() {
    let unpinned = FLAKE
        .lines()
        .filter(|line| !line.trim().starts_with(DECLARATION))
        .collect::<Vec<_>>()
        .join("\n");
    let lock: Value = serde_json::from_str(LOCK).unwrap();
    assert!(std::panic::catch_unwind(|| assert_owned(&unpinned, &lock)).is_err());
}
