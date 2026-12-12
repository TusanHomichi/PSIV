//! The spec describes every document a pack holds: the committed sandbox
//! pack (and, when present, the local runtime pack) loads through the kit
//! with no mods and composes to exactly its own files.

use super::{OPTIONAL, content_spec, families, files};
use crate::mods::ext::PsivExt;
use kit_diag::SourceMap;
use kit_pack::compose::DocWire;
use kit_pack::{DirectorySource, LoadOptions, OpenPack, load, open_pack};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;

#[test]
fn spec_builds_with_every_document() {
    let spec = content_spec();
    for (name, _) in files() {
        assert!(spec.pack().docs.contains_key(name), "{name} has no type");
    }
    for (name, _, _) in families() {
        assert!(spec.pack().docs.contains_key(name), "{name} has no type");
    }
}

#[test]
fn every_optional_document_is_a_file_the_spec_places() {
    for name in OPTIONAL {
        let entry = content_spec().docs().get(*name);
        assert!(
            entry.is_some_and(|e| !e.required),
            "{name} is not an optional spec document"
        );
    }
}

/// Every document of `root` composes, with no mods, to its file as written.
fn assert_composes_to_its_files(open: OpenPack<PsivExt>, sources: &mut SourceMap) {
    let root = open.source.clone();
    let mut content = load(content_spec(), &[&open], &LoadOptions::default(), sources)
        .unwrap_or_else(|report| panic!("{}", report.render(sources)));
    let listed = root.list().expect("list the pack");
    let mut checked = BTreeSet::new();
    for path in &listed {
        let Some(owner) = content_spec().owner(path) else {
            continue;
        };
        assert!(owner.member.is_empty(), "{path} is in a merged directory");
        let doc = owner.doc;
        content
            .doc(&doc, sources)
            .unwrap_or_else(|report| panic!("{doc}: {}", report.render(sources)));
        let Some(DocWire::File(composed)) = content.value(&doc) else {
            panic!("{doc} did not compose to one file");
        };
        let written: Value =
            serde_json::from_slice(&root.read(path).expect("read")).expect("pack JSON");
        assert_eq!(composed, written, "{doc} composed differently");
        checked.insert(doc);
    }
    for (name, entry) in content_spec().docs() {
        if entry.required && !families().iter().any(|(family, _, _)| family == name) {
            assert!(checked.contains(name), "required {name} was not checked");
        }
    }
}

#[test]
fn sandbox_pack_composes_to_its_files() {
    let mut sources = SourceMap::new();
    let source = Arc::new(DirectorySource::new(psiv_testkit::sandbox_pack()));
    let open = open_pack::<PsivExt>(source, &mut sources)
        .unwrap_or_else(|e| panic!("sandbox mod.json: {e}"));
    assert_composes_to_its_files(open, &mut sources);
}

#[test]
fn runtime_pack_composes_to_its_files() {
    let Some(dir) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let mut sources = SourceMap::new();
    let source = Arc::new(DirectorySource::new(&dir));
    let open = open_pack::<PsivExt>(source, &mut sources)
        .unwrap_or_else(|e| panic!("runtime pack mod.json: {e}"));
    assert_composes_to_its_files(open, &mut sources);
}
