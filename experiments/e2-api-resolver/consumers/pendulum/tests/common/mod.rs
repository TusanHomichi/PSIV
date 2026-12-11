//! Invented Pendulum-shaped packs, in memory and on disk.

#![allow(dead_code, reason = "each test file uses part of the fixtures")]

use consumer_pendulum::{PendulumExt, Tables, schema};
use reborn_kit::{
    Content, ContentSchema, ErrorKind, MemorySource, Pack, Report, SourceMap, load, open_pack,
};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

pub fn manifest(id: &str, kind: &str, extra: &Value) -> String {
    let mut m =
        json!({ "schema_version": 1, "id": id, "name": id, "version": "1.0.0", "kind": kind });
    for (k, v) in extra.as_object().into_iter().flatten() {
        m[k] = v.clone();
    }
    serde_json::to_string_pretty(&m).expect("json")
}

pub fn base_files() -> Vec<(&'static str, String)> {
    vec![
        ("mod.json", manifest("base_sim", "base", &json!({}))),
        ("factions.json", json!({"wardens": {"name": "Wardens"}, "drifters": {"name": "Drifters", "hostile": true}}).to_string()),
        ("npcs/ada.json", json!({"id": "ada", "name": "Ada Quill", "faction": "wardens"}).to_string()),
        ("npcs/brun.json", json!({"id": "brun", "name": "Brun", "faction": "drifters"}).to_string()),
        ("dialogue/market.json", json!({"market.greet": {"speaker": "ada", "text": "Fresh bread!"}}).to_string()),
        ("dialogue/docks.json", json!({"docks.warn": {"speaker": "brun", "text": "Keep clear of the cranes."}}).to_string()),
    ]
}

pub fn base_source() -> MemorySource {
    base_files()
        .into_iter()
        .fold(MemorySource::new("packs/base_sim"), |s, (p, t)| {
            s.with(p, t)
        })
}

pub fn overlay_source(id: &str, files: &[(&str, &str)]) -> MemorySource {
    files.iter().fold(
        MemorySource::new(format!("mods/{id}"))
            .with("mod.json", manifest(id, "overlay", &json!({}))),
        |s, (p, t)| s.with(p, *t),
    )
}

pub fn write_dir(dir: &Path, files: &[(&str, String)]) {
    for (path, text) in files {
        let full = dir.join(path);
        fs::create_dir_all(full.parent().expect("parent")).expect("mkdir");
        fs::write(full, text).expect("write");
    }
}

pub struct World {
    pub schema: ContentSchema,
    pub tables: Tables,
    pub sources: SourceMap,
}

impl World {
    pub fn new() -> Self {
        let (schema, tables) = schema();
        Self {
            schema,
            tables,
            sources: SourceMap::new(),
        }
    }

    pub fn open(&mut self, src: MemorySource) -> Pack<PendulumExt> {
        open_pack(Box::new(src), &mut self.sources).expect("pack opens")
    }

    pub fn load(&mut self, packs: &[&Pack<PendulumExt>]) -> Result<Content, Report> {
        load(&self.schema, packs, &mut self.sources)
    }

    pub fn with_overlay(&mut self, id: &str, files: &[(&str, &str)]) -> Result<Content, Report> {
        let base = self.open(base_source());
        let overlay = self.open(overlay_source(id, files));
        self.load(&[&base, &overlay])
    }
}

pub fn kinds(report: &Report) -> Vec<&ErrorKind> {
    report.errors.iter().map(|e| &e.kind).collect()
}
