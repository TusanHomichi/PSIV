//! Invented PSIV-shaped packs built in memory.

#![allow(dead_code, reason = "each test file uses part of the fixtures")]

use consumer_psiv::{PsivExt, Tables, schema};
use reborn_kit::{
    Content, ContentSchema, ErrorKind, MemorySource, Pack, Report, SourceMap, load, open_pack,
};
use serde_json::{Value, json};

pub const ART: &[u8] = b"\x89PNG invented art 001";
pub const INDICES: &[u8] = b"\x89PNG invented indices 001";

pub fn manifest(id: &str, kind: &str, extra: &Value) -> String {
    let mut m =
        json!({ "schema_version": 1, "id": id, "name": id, "version": "1.0.0", "kind": kind });
    for (k, v) in extra.as_object().into_iter().flatten() {
        m[k] = v.clone();
    }
    m.to_string()
}

pub fn dialogue_entry(id: u16, portrait: bool, pages: &[&[&str]]) -> Value {
    let mut segments = Vec::new();
    if portrait {
        segments.push(json!({"code": "0xF6", "ctrl": "portrait", "operands": [3]}));
    }
    let mut out_pages = Vec::new();
    let mut flat = Vec::new();
    for (p, page) in pages.iter().enumerate() {
        if p > 0 {
            segments.push(json!({"code": "0xFD", "ctrl": "wait", "operands": []}));
        }
        for (l, line) in page.iter().enumerate() {
            if l > 0 {
                segments.push(json!({"code": "0xFC", "ctrl": "newline", "operands": []}));
            }
            segments.push(json!({ "text": line }));
            flat.push(*line);
        }
        out_pages.push(
            json!({ "lines": page, "end": if p + 1 < pages.len() { "wait" } else { "end" } }),
        );
    }
    json!({ "id": id, "text": flat.join("\n"), "segments": segments, "pages": out_pages })
}

pub fn base_items() -> Value {
    json!([
        { "id": 0, "name": "Copper Band", "price": 40, "tags": ["ring", "starter"] },
        { "id": 1, "name": "Field Tonic", "price": 12 }
    ])
}

pub fn base_source() -> MemorySource {
    MemorySource::new("data/base")
        .with("mod.json", manifest("base", "base", &json!({})))
        .with("items.json", base_items().to_string())
        .with(
            "text/dialogue.json",
            json!({ "entries": [
                dialogue_entry(0, true, &[&["Welcome to Port Vell.", "Mind the nets."]]),
                dialogue_entry(1, false, &[&["The tide is out."]]),
            ]})
            .to_string(),
        )
        .with(
            "maps/001.json",
            json!({ "id": 1, "name": "Port Vell", "width": 32, "height": 24,
                    "map_update_images": { "maps/001.png": "maps/001_indices.png" } })
            .to_string(),
        )
        .with("maps/001.png", ART)
        .with("maps/001_indices.png", INDICES)
        .with(
            "portraits/hero.png",
            b"\x89PNG invented portrait".as_slice(),
        )
        .with(
            "manifest.json",
            json!({ "maps": [ { "id": 1, "file": "maps/001.json", "source_sha1": "5f1d" } ] })
                .to_string(),
        )
}

pub fn overlay_source(id: &str, files: &[(&str, &[u8])]) -> MemorySource {
    overlay_with(id, &json!({}), files)
}

pub fn overlay_with(id: &str, extra: &Value, files: &[(&str, &[u8])]) -> MemorySource {
    let mut src =
        MemorySource::new(format!("mods/{id}")).with("mod.json", manifest(id, "overlay", extra));
    for (path, bytes) in files {
        src = src.with(path, *bytes);
    }
    src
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

    pub fn open(&mut self, src: MemorySource) -> Pack<PsivExt> {
        open_pack(Box::new(src), &mut self.sources).expect("pack opens")
    }

    pub fn load(&mut self, packs: &[&Pack<PsivExt>]) -> Result<Content, Report> {
        load(&self.schema, packs, &mut self.sources)
    }

    /// Loads base + one overlay built from `files`.
    pub fn with_overlay(&mut self, id: &str, files: &[(&str, &[u8])]) -> Result<Content, Report> {
        let base = self.open(base_source());
        let overlay = self.open(overlay_source(id, files));
        self.load(&[&base, &overlay])
    }
}

pub fn kinds(report: &Report) -> Vec<&ErrorKind> {
    report.errors.iter().map(|e| &e.kind).collect()
}
