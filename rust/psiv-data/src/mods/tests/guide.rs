//! The worked examples of `docs/MODDING.md`. Every ```` ```json <file> ````
//! block names the file it is (`mod.json` or `patches/<pack path>`); each
//! must satisfy the schema published for that file, and over the retail pack
//! (when one is present) load as the guide says. The refused edit the guide
//! shows must read as the loader words it.

use super::super::test_fixtures::{docs_modding_md, write_mod_patch};
use super::schemas::validator;
use super::*;
use crate::mods::ext::parse_manifest;
use crate::mods::schema_gen::{MOD_SCHEMA_FILE, patch_schema_of};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Parser, Tag, TagEnd};
use serde_json::Value;

/// One fenced block of the guide: its info string's words after the
/// language, the section it sits in, and its text.
struct Block {
    language: String,
    file: Option<String>,
    section: String,
    text: String,
}

fn blocks(markdown: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut section = String::new();
    let mut heading: Option<String> = None;
    let mut open: Option<Block> = None;
    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::Heading {
                level: HeadingLevel::H2,
                ..
            }) => heading = Some(String::new()),
            Event::End(TagEnd::Heading(HeadingLevel::H2)) => {
                section = heading.take().unwrap_or_default();
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                let mut words = info.split_whitespace();
                open = Some(Block {
                    language: words.next().unwrap_or_default().to_owned(),
                    file: words.next().map(str::to_owned),
                    section: section.clone(),
                    text: String::new(),
                });
            }
            Event::End(TagEnd::CodeBlock) => out.extend(open.take()),
            Event::Text(text) | Event::Code(text) => {
                if let Some(block) = &mut open {
                    block.text.push_str(&text);
                } else if let Some(heading) = &mut heading {
                    heading.push_str(&text);
                }
            }
            _ => {}
        }
    }
    out
}

/// The guide's JSON examples as `(file, value)`.
fn examples() -> Vec<(String, Value)> {
    let guide = fs::read_to_string(docs_modding_md()).unwrap();
    blocks(&guide)
        .into_iter()
        .filter(|b| b.language == "json")
        .map(|b| {
            let file = b.file.unwrap_or_else(|| {
                panic!(
                    "a ```json block under `{}` names no file: write ```json mod.json or \
                     ```json patches/<pack path>",
                    b.section
                )
            });
            let value = serde_json::from_str(&b.text)
                .unwrap_or_else(|e| panic!("{file} under `{}`: {e}", b.section));
            (file, value)
        })
        .collect()
}

#[test]
fn every_guide_example_names_its_file_and_satisfies_its_schema() {
    let examples = examples();
    let files: Vec<&str> = examples.iter().map(|(f, _)| f.as_str()).collect();
    assert!(files.contains(&"mod.json"), "{files:?}");
    assert!(
        files.iter().filter(|f| f.starts_with("patches/")).count() >= 4,
        "{files:?}"
    );
    for (file, value) in &examples {
        let schema = if file == "mod.json" {
            parse_manifest(value).unwrap_or_else(|e| panic!("{file}: {e}"));
            MOD_SCHEMA_FILE.to_owned()
        } else {
            let rel = file
                .strip_prefix("patches/")
                .unwrap_or_else(|| panic!("{file} is neither mod.json nor under patches/"));
            patch_schema_of(rel).unwrap_or_else(|| panic!("{file} is no pack file a mod patches"))
        };
        let errors: Vec<String> = validator(&schema)
            .iter_errors(value)
            .map(|e| e.to_string())
            .collect();
        assert!(errors.is_empty(), "{file} against {schema}: {errors:?}");
    }
}

#[test]
fn every_guide_patch_loads_over_the_retail_pack() {
    let Some(pack) = psiv_testkit::runtime_pack("battle/formations.json") else {
        return;
    };
    let scratch = scratch_dir("guide-retail");
    for (n, (file, value)) in examples().iter().enumerate() {
        let Some(rel) = file.strip_prefix("patches/") else {
            continue;
        };
        let mods = scratch.join(format!("mods-{n}"));
        let id = format!("guide-{n}");
        let dir = init_mod(&mods, &id, &json!({}));
        write_mod_patch(&dir, rel, value);
        if let Err(e) = boot(&pack, &mods, &all_on(&[&id])) {
            panic!("{file}: {e}");
        }
    }
}

#[test]
fn the_guides_refused_edit_reads_as_the_loader_refuses_it() {
    let guide = fs::read_to_string(docs_modding_md()).unwrap();
    let shown = blocks(&guide)
        .into_iter()
        .find(|b| b.section == "When an edit does not fit" && b.language == "text")
        .expect("`When an edit does not fit` shows the error in a ```text block");
    let (_scratch, base, mods) = synthetic("guide-refused");
    let tough = init_mod(&mods, "tough-zoran", &json!({}));
    write_mod_patch(
        &tough,
        "battle/enemies.json",
        &json!({"enemies": {"10": {"hp": 70000}}}),
    );
    let err = boot(&base, &mods, &all_on(&["tough-zoran"])).unwrap_err();
    assert_eq!(
        err.to_string().lines().next(),
        shown.text.lines().next(),
        "{err}"
    );
}
