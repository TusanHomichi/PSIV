//! A release must identify the exact upstream FM implementation it links.
//! An in-tree copy would drop out of the third-party source and notice list.

use toml::{Table, Value};

#[test]
fn the_mixer_uses_one_pinned_revision_of_the_standalone_fm_core() {
    let workspace: Table = toml::from_str(include_str!("../../Cargo.toml")).unwrap();
    let mixer: Table = toml::from_str(include_str!("../../psiv-sound/Cargo.toml")).unwrap();
    let lock: Table = toml::from_str(include_str!("../../Cargo.lock")).unwrap();
    assert_eq!(
        mixer["dependencies"]["opn2"]["workspace"].as_bool(),
        Some(true)
    );

    let declared = &workspace["workspace"]["dependencies"]["opn2"];
    let repo = declared
        .get("git")
        .and_then(Value::as_str)
        .expect("upstream opn2 repository");
    let rev = declared
        .get("rev")
        .and_then(Value::as_str)
        .expect("pinned opn2 revision");
    assert_eq!(rev.len(), 40);
    assert!(rev.bytes().all(|b| b.is_ascii_hexdigit()));

    let chips: Vec<_> = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|pkg| pkg["name"].as_str() == Some("opn2"))
        .collect();
    assert_eq!(chips.len(), 1);
    let source = format!("git+{repo}?rev={rev}#{rev}");
    assert_eq!(chips[0]["source"].as_str(), Some(source.as_str()));
}
