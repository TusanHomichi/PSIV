//! PSIV's two authoring shorthands, as kit codecs.
//!
//! - [`DialogueCodec`] (`replace`, `lines`, `keep_portrait`) rewrites a
//!   dialogue entry's control-coded `segments`, its `pages` and its plain
//!   `text` together, so an author never edits three views of one string.
//!   An entry added under `$add` may be written as `{"lines": [...]}`.
//! - [`PaletteCodec`] (`palette: {"maps/x.png": "live" | "baked"}`) adds or
//!   removes a map's `map_update_images` redirect to the palette-index image
//!   (`maps/x_indices.png`), refusing a redirect to an index image older than
//!   the art it indexes.
//!
//! The kit expands a shorthand into the whole stored record and diffs that
//! into an ordinary patch, so provenance, conflicts and the patch schema see
//! plain writes; `encode` is the inverse `psiv-pack mod diff` uses.

use kit_pack::codec::{CodecCx, CodecError, ShorthandCodec};
use kit_pack::source::RelPath;
use serde_json::{Map, Value, json};
use std::fmt;

/// Why a dialogue shorthand cannot apply.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DialogueError {
    /// `replace` and `lines` on one entry.
    BothShorthands,
    /// `replace` is not a list of `[old, new]` string pairs.
    ReplaceShape {
        /// The offending pair, if one.
        index: Option<usize>,
    },
    /// A `replace` pair with an empty `old`.
    EmptyOld {
        /// Pair index.
        index: usize,
    },
    /// A `replace` pair whose `old` occurs in no text segment.
    NoMatch {
        /// Pair index.
        index: usize,
        /// The missing text.
        old: String,
    },
    /// `lines` is not a non-empty list of strings or of non-empty pages.
    LinesShape,
    /// `keep_portrait` without `lines`, or not a boolean.
    KeepPortrait,
    /// `replace` or `keep_portrait` on an entry added under `$add`.
    NotOnAdd {
        /// The key.
        key: &'static str,
    },
}

impl fmt::Display for DialogueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BothShorthands => f.write_str(
                "dialogue `replace` and `lines` cannot both edit one entry: `lines` rewrites \
                 the text `replace` would change",
            ),
            Self::ReplaceShape { index: None } => {
                f.write_str("dialogue `replace` must be an array of [old, new] string pairs")
            }
            Self::ReplaceShape { index: Some(i) } => write!(
                f,
                "dialogue `replace[{i}]` must be a 2-element [old, new] array of strings"
            ),
            Self::EmptyOld { index } => write!(
                f,
                "dialogue `replace[{index}][0]` is empty; name the text to replace"
            ),
            Self::NoMatch { index, old } => write!(
                f,
                "dialogue `replace[{index}]` did not match any text segment: {old:?}"
            ),
            Self::LinesShape => f.write_str(
                "dialogue `lines` must be a non-empty array of strings, or of non-empty pages \
                 of strings",
            ),
            Self::KeepPortrait => {
                f.write_str("dialogue `keep_portrait` must be a boolean beside `lines`")
            }
            Self::NotOnAdd { key } => write!(
                f,
                "dialogue `{key}` edits an existing entry; an entry added under `$add` takes \
                 `lines`"
            ),
        }
    }
}

impl std::error::Error for DialogueError {}

/// `replace` / `lines` / `keep_portrait` over dialogue entries
/// (`trees/*/entries` and `system_messages/messages` of `dialogue/trees.json`).
#[derive(Debug, Clone, Copy)]
pub struct DialogueCodec;

/// A `$FD` wait between pages, as the extractor writes it.
fn wait_segment() -> Value {
    json!({"code": "0xFD", "ctrl": "wait", "operands": []})
}

/// A `$FC` newline between the lines of a page, as the extractor writes it.
fn newline_segment() -> Value {
    json!({"code": "0xFC", "ctrl": "newline", "operands": []})
}

fn replace_pairs(value: &Value) -> Result<Vec<(String, String)>, DialogueError> {
    let pairs = value
        .as_array()
        .ok_or(DialogueError::ReplaceShape { index: None })?;
    pairs
        .iter()
        .enumerate()
        .map(|(index, pair)| match pair.as_array().map(Vec::as_slice) {
            Some([Value::String(old), Value::String(_)]) if old.is_empty() => {
                Err(DialogueError::EmptyOld { index })
            }
            Some([Value::String(old), Value::String(new)]) => Ok((old.clone(), new.clone())),
            _ => Err(DialogueError::ReplaceShape { index: Some(index) }),
        })
        .collect()
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()
        .filter(|a| !a.is_empty())?
        .iter()
        .map(|v| v.as_str().map(str::to_owned))
        .collect()
}

/// `lines`: one page of strings, or a list of non-empty pages.
fn pages(value: &Value) -> Result<Vec<Vec<String>>, DialogueError> {
    if let Some(one) = strings(value) {
        return Ok(vec![one]);
    }
    value
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or(DialogueError::LinesShape)?
        .iter()
        .map(|page| strings(page).ok_or(DialogueError::LinesShape))
        .collect()
}

fn apply_replace(entry: &mut Value, pairs: &[(String, String)]) -> Result<(), DialogueError> {
    for (index, (old, new)) in pairs.iter().enumerate() {
        let mut matched = false;
        let segments = entry.get_mut("segments").and_then(Value::as_array_mut);
        for seg in segments.into_iter().flatten() {
            if let Some(text) = seg.get_mut("text")
                && let Some(replaced) = text
                    .as_str()
                    .filter(|t| t.contains(old.as_str()))
                    .map(|t| t.replace(old.as_str(), new))
            {
                *text = Value::String(replaced);
                matched = true;
            }
        }
        if !matched {
            return Err(DialogueError::NoMatch {
                index,
                old: old.clone(),
            });
        }
        let pages = entry.get_mut("pages").and_then(Value::as_array_mut);
        for page in pages.into_iter().flatten() {
            let lines = page.get_mut("lines").and_then(Value::as_array_mut);
            for line in lines.into_iter().flatten() {
                if let Some(s) = line.as_str().filter(|s| s.contains(old.as_str())) {
                    *line = Value::String(s.replace(old.as_str(), new));
                }
            }
        }
        if let Some(text) = entry.get_mut("text")
            && let Some(replaced) = text.as_str().map(|t| t.replace(old.as_str(), new))
        {
            *text = Value::String(replaced);
        }
    }
    Ok(())
}

/// Rewrites `entry`'s three views from `page_lines`, keeping a leading
/// portrait control when `keep_portrait`.
fn apply_lines(entry: &mut Map<String, Value>, page_lines: &[Vec<String>], keep_portrait: bool) {
    let portrait = entry
        .get("segments")
        .and_then(Value::as_array)
        .and_then(|s| s.first())
        .filter(|seg| keep_portrait && seg["ctrl"] == "portrait")
        .cloned();
    let mut segments: Vec<Value> = portrait.into_iter().collect();
    let mut out_pages = Vec::with_capacity(page_lines.len());
    let mut flat = Vec::new();
    for (p, page) in page_lines.iter().enumerate() {
        if p > 0 {
            segments.push(wait_segment());
        }
        for (l, line) in page.iter().enumerate() {
            if l > 0 {
                segments.push(newline_segment());
            }
            segments.push(json!({ "text": line }));
            flat.push(line.as_str());
        }
        let end = if p + 1 < page_lines.len() {
            "wait"
        } else {
            "end"
        };
        out_pages.push(json!({ "lines": page, "end": end }));
    }
    entry.insert("segments".into(), Value::Array(segments));
    entry.insert("pages".into(), Value::Array(out_pages));
    entry.insert("text".into(), Value::String(flat.join("\n")));
}

fn keep_portrait(shorthand: &Map<String, Value>) -> Result<bool, DialogueError> {
    match shorthand.get("keep_portrait") {
        None => Ok(true),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(DialogueError::KeepPortrait),
    }
}

fn texts(entry: &Value) -> Vec<Option<&str>> {
    entry["segments"].as_array().map_or_else(Vec::new, |s| {
        s.iter().map(|seg| seg["text"].as_str()).collect()
    })
}

/// Schema of `lines`: one page of strings, or non-empty pages of strings.
fn lines_schema() -> Value {
    let page = json!({"type": "array", "minItems": 1, "items": {"type": "string"}});
    json!({
        "oneOf": [page, {"type": "array", "minItems": 1, "items": page}],
        "description": "The entry's new text: lines of one window, or a list of windows."
    })
}

impl ShorthandCodec for DialogueCodec {
    fn name(&self) -> &'static str {
        "dialogue"
    }

    fn keys(&self) -> &'static [&'static str] {
        &["replace", "lines", "keep_portrait"]
    }

    fn writes(&self) -> &'static [&'static str] {
        &["text", "segments", "pages"]
    }

    fn expand(
        &self,
        _cx: &CodecCx<'_>,
        base: &Value,
        shorthand: &Map<String, Value>,
    ) -> Result<Value, CodecError> {
        let mut entry = base.clone();
        match (shorthand.get("replace"), shorthand.get("lines")) {
            (Some(_), Some(_)) => return Err(Box::new(DialogueError::BothShorthands)),
            (Some(r), None) => {
                if shorthand.contains_key("keep_portrait") {
                    return Err(Box::new(DialogueError::KeepPortrait));
                }
                apply_replace(&mut entry, &replace_pairs(r)?)?;
            }
            (None, Some(l)) => {
                let keep = keep_portrait(shorthand)?;
                let page_lines = pages(l)?;
                let Some(obj) = entry.as_object_mut() else {
                    return Err(Box::new(DialogueError::LinesShape));
                };
                apply_lines(obj, &page_lines, keep);
            }
            (None, None) => return Err(Box::new(DialogueError::KeepPortrait)),
        }
        Ok(entry)
    }

    fn encode(&self, cx: &CodecCx<'_>, base: &Value, edited: &Value) -> Option<Map<String, Value>> {
        let (b, e) = (base.as_object()?, edited.as_object()?);
        let same_outside = b
            .keys()
            .chain(e.keys())
            .all(|k| self.writes().contains(&k.as_str()) || b.get(k) == e.get(k));
        if !same_outside || base == edited {
            return None;
        }
        let mut candidates = Vec::new();
        // `replace` when only text runs changed, one pair per changed run.
        let (bt, et) = (texts(base), texts(edited));
        if bt.len() == et.len()
            && b.get("segments").and_then(Value::as_array).map(Vec::len)
                == e.get("segments").and_then(Value::as_array).map(Vec::len)
        {
            let mut pairs: Vec<Value> = Vec::new();
            let mut only_text = true;
            for (i, (old, new)) in bt.iter().zip(&et).enumerate() {
                if base["segments"][i] == edited["segments"][i] {
                    continue;
                }
                match (old, new) {
                    (Some(old), Some(new)) => {
                        let pair = json!([old, new]);
                        if !pairs.contains(&pair) {
                            pairs.push(pair);
                        }
                    }
                    _ => only_text = false,
                }
            }
            if only_text && !pairs.is_empty() {
                candidates.push(json!({ "replace": pairs }));
            }
        }
        // Otherwise `lines`, keeping the portrait or dropping it.
        if let Some(edited_pages) = edited["pages"].as_array() {
            let page_lines: Vec<Value> = edited_pages.iter().map(|p| p["lines"].clone()).collect();
            let lines = match page_lines.as_slice() {
                [one] => one.clone(),
                _ => Value::Array(page_lines),
            };
            candidates.push(json!({ "lines": lines }));
            candidates.push(json!({ "lines": lines, "keep_portrait": false }));
        }
        candidates
            .into_iter()
            .filter_map(|c| c.as_object().cloned())
            .find(|c| self.expand(cx, base, c).is_ok_and(|v| v == *edited))
    }

    fn expand_new(
        &self,
        _cx: &CodecCx<'_>,
        shorthand: &Map<String, Value>,
        plain: &Map<String, Value>,
    ) -> Option<Result<Value, CodecError>> {
        for key in ["replace", "keep_portrait"] {
            if shorthand.contains_key(key) {
                return Some(Err(Box::new(DialogueError::NotOnAdd { key })));
            }
        }
        let page_lines = match shorthand.get("lines").map(pages) {
            Some(Ok(p)) => p,
            Some(Err(e)) => return Some(Err(Box::new(e))),
            None => return Some(Err(Box::new(DialogueError::LinesShape))),
        };
        let mut row = plain.clone();
        apply_lines(&mut row, &page_lines, false);
        Some(Ok(Value::Object(row)))
    }

    fn patch_key_schemas(&self) -> Vec<(&'static str, Value)> {
        vec![
            (
                "replace",
                json!({
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "array",
                        "prefixItems": [{"type": "string", "minLength": 1}, {"type": "string"}],
                        "minItems": 2,
                        "maxItems": 2
                    },
                    "description": "[old, new] pairs, each replaced in every text segment."
                }),
            ),
            ("lines", lines_schema()),
            (
                "keep_portrait",
                json!({
                    "type": "boolean",
                    "description": "Beside `lines`: keep the entry's leading portrait (default true)."
                }),
            ),
        ]
    }

    fn patch_constraints(&self) -> Option<Value> {
        Some(json!({
            "not": {"required": ["replace", "lines"]},
            "dependentRequired": {"keep_portrait": ["lines"]}
        }))
    }

    fn add_row_schema(&self) -> Option<Value> {
        Some(json!({
            "type": "object",
            "properties": {"lines": lines_schema()},
            "required": ["lines"],
            "additionalProperties": false
        }))
    }
}

/// Why a palette shorthand cannot apply.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PaletteError {
    /// `palette` is not an object.
    Shape,
    /// The key is not a map image (`maps/<name>.png`).
    NotMapArt {
        /// The key.
        image: String,
    },
    /// A mode other than `live` or `baked`.
    UnknownMode {
        /// The image.
        image: String,
    },
    /// `live` without any pack supplying the index image.
    MissingIndex {
        /// The index image path.
        index: String,
    },
    /// `live` where a later pack replaced the art than supplied its index.
    StaleIndex {
        /// The image.
        image: String,
        /// Its index image.
        index: String,
    },
}

impl fmt::Display for PaletteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Shape => {
                f.write_str("`palette` must be an object of map images to \"live\" or \"baked\"")
            }
            Self::NotMapArt { image } => {
                write!(
                    f,
                    "`palette` key {image:?} is not a map image `maps/<name>.png`"
                )
            }
            Self::UnknownMode { image } => {
                write!(f, "`palette` {image:?} must be \"live\" or \"baked\"")
            }
            Self::MissingIndex { index } => write!(
                f,
                "`palette` \"live\" needs the palette-index image {index:?}, which no pack supplies"
            ),
            Self::StaleIndex { image, index } => write!(
                f,
                "`palette` \"live\": {image:?} was replaced after {index:?}, so the index image \
                 no longer matches the art; supply a new index image or use \"baked\""
            ),
        }
    }
}

impl std::error::Error for PaletteError {}

/// `palette` over a map document's root, writing `map_update_images`.
#[derive(Debug, Clone, Copy)]
pub struct PaletteCodec;

/// The palette-index image the builder writes for map art `maps/<name>.png`.
#[must_use]
pub fn index_image(image: &str) -> Option<String> {
    let stem = image.strip_prefix("maps/")?.strip_suffix(".png")?;
    (!stem.is_empty() && !stem.contains('/')).then(|| format!("maps/{stem}_indices.png"))
}

const REDIRECTS: &str = "map_update_images";

impl ShorthandCodec for PaletteCodec {
    fn name(&self) -> &'static str {
        "palette"
    }

    fn keys(&self) -> &'static [&'static str] {
        &["palette"]
    }

    fn writes(&self) -> &'static [&'static str] {
        &[REDIRECTS]
    }

    fn expand(
        &self,
        cx: &CodecCx<'_>,
        base: &Value,
        shorthand: &Map<String, Value>,
    ) -> Result<Value, CodecError> {
        let modes = shorthand
            .get("palette")
            .and_then(Value::as_object)
            .ok_or(PaletteError::Shape)?;
        let mut record = base.clone();
        let Some(fields) = record.as_object_mut() else {
            return Err(Box::new(PaletteError::Shape));
        };
        let mut redirects = fields
            .get(REDIRECTS)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let layer = |p: &str| {
            RelPath::parse(p)
                .ok()
                .and_then(|p| cx.assets.get(&p).copied())
        };
        for (image, mode) in modes {
            let index = index_image(image).ok_or_else(|| PaletteError::NotMapArt {
                image: image.clone(),
            })?;
            match mode.as_str() {
                Some("baked") => {
                    redirects.remove(image);
                }
                Some("live") => {
                    let index_layer = layer(&index).ok_or_else(|| PaletteError::MissingIndex {
                        index: index.clone(),
                    })?;
                    if layer(image).is_some_and(|art| art > index_layer) {
                        return Err(Box::new(PaletteError::StaleIndex {
                            image: image.clone(),
                            index,
                        }));
                    }
                    redirects.insert(image.clone(), Value::String(index));
                }
                _ => {
                    return Err(Box::new(PaletteError::UnknownMode {
                        image: image.clone(),
                    }));
                }
            }
        }
        // A map without redirects leaves the field out, as the builder does.
        if !redirects.is_empty() || fields.contains_key(REDIRECTS) {
            fields.insert(REDIRECTS.to_owned(), Value::Object(redirects));
        }
        Ok(record)
    }

    fn encode(&self, cx: &CodecCx<'_>, base: &Value, edited: &Value) -> Option<Map<String, Value>> {
        let (b, e) = (base.as_object()?, edited.as_object()?);
        if b.keys()
            .chain(e.keys())
            .any(|k| k != REDIRECTS && b.get(k) != e.get(k))
        {
            return None;
        }
        let redirects = |m: &Map<String, Value>| {
            m.get(REDIRECTS)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
        };
        let (before, after) = (redirects(b), redirects(e));
        let mut palette = Map::new();
        for image in before.keys().chain(after.keys()) {
            match (before.get(image), after.get(image)) {
                (x, y) if x == y => {}
                (_, None) => {
                    palette.insert(image.clone(), json!("baked"));
                }
                (_, Some(Value::String(to)))
                    if index_image(image).as_deref() == Some(to.as_str()) =>
                {
                    palette.insert(image.clone(), json!("live"));
                }
                _ => return None,
            }
        }
        if palette.is_empty() {
            return None;
        }
        let shorthand = Map::from_iter([("palette".to_owned(), Value::Object(palette))]);
        self.expand(cx, base, &shorthand)
            .ok()
            .filter(|v| v == edited)
            .map(|_| shorthand)
    }

    fn patch_key_schemas(&self) -> Vec<(&'static str, Value)> {
        vec![(
            "palette",
            json!({
                "type": "object",
                "minProperties": 1,
                "propertyNames": {"pattern": "^maps/[^/]+\\.png$"},
                "additionalProperties": {"enum": ["live", "baked"]},
                "description": "Per map image: \"live\" draws it through its `_indices.png` with the live palette, \"baked\" draws its own colours."
            }),
        )]
    }
}

#[cfg(test)]
#[path = "codecs_tests.rs"]
mod tests;
