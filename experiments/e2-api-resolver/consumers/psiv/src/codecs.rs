//! PSIV's two authoring shorthands as round-trippable kit codecs.
//!
//! - [`DialogueCodec`]: `"replace": [[old, new], ...]` and
//!   `"lines": [...]` (+ `"keep_portrait"`), rewriting `text`, `segments`
//!   and `pages` together (PSIV `dialogue_patch.rs`).
//! - [`PaletteCodec`]: `"palette": { "maps/x.png": "live" | "baked" }`,
//!   the explicit form of PSIV's map-art redirect (`map_art.rs`).
//!
//! Errors are typed; the loader carries them as
//! `ErrorKind::Shorthand`, and callers downcast instead of matching text.

use reborn_kit::{CodecCx, CodecError, RelPath, ShorthandCodec};
use serde_json::{Map, Value, json};
use std::fmt;

/// Why a dialogue shorthand cannot apply.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DialogueError {
    /// `replace` and `lines` together: `lines` rewrites what `replace` edits.
    BothShorthands,
    /// `replace` is not a list of `[old, new]` string pairs.
    ReplaceShape {
        /// Offending pair, if any.
        index: Option<usize>,
    },
    /// An empty `old` would match between every character.
    EmptyOld {
        /// Pair index.
        index: usize,
    },
    /// `old` appears in no segment.
    NoMatch {
        /// Pair index.
        index: usize,
        /// The text looked for.
        old: String,
    },
    /// `lines` is not a non-empty list of lines or of non-empty pages.
    LinesShape,
    /// `keep_portrait` without `lines`, or not a boolean.
    KeepPortrait,
}

impl fmt::Display for DialogueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for DialogueError {}

/// The dialogue shorthands.
#[derive(Debug, Clone, Copy)]
pub struct DialogueCodec;

fn segment_texts(entry: &Value) -> Vec<Option<&str>> {
    entry["segments"].as_array().map_or_else(Vec::new, |s| {
        s.iter().map(|seg| seg["text"].as_str()).collect()
    })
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

fn pages(value: &Value) -> Result<Vec<Vec<String>>, DialogueError> {
    let arr = value
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or(DialogueError::LinesShape)?;
    if arr.iter().all(Value::is_string) {
        return Ok(vec![
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
        ]);
    }
    arr.iter()
        .map(|page| {
            let lines = page
                .as_array()
                .filter(|p| !p.is_empty())
                .ok_or(DialogueError::LinesShape)?;
            lines
                .iter()
                .map(|l| {
                    l.as_str()
                        .map(str::to_owned)
                        .ok_or(DialogueError::LinesShape)
                })
                .collect()
        })
        .collect()
}

fn apply_replace(entry: &mut Value, pairs: &[(String, String)]) -> Result<(), DialogueError> {
    for (index, (old, new)) in pairs.iter().enumerate() {
        let mut matched = false;
        for seg in entry["segments"].as_array_mut().into_iter().flatten() {
            if let Some(text) = seg["text"].as_str().filter(|t| t.contains(old.as_str())) {
                seg["text"] = Value::String(text.replace(old.as_str(), new));
                matched = true;
            }
        }
        for page in entry["pages"].as_array_mut().into_iter().flatten() {
            for line in page["lines"].as_array_mut().into_iter().flatten() {
                if let Some(s) = line.as_str().filter(|s| s.contains(old.as_str())) {
                    *line = Value::String(s.replace(old.as_str(), new));
                }
            }
        }
        if let Some(text) = entry["text"].as_str() {
            entry["text"] = Value::String(text.replace(old.as_str(), new));
        }
        if !matched {
            return Err(DialogueError::NoMatch {
                index,
                old: old.clone(),
            });
        }
    }
    Ok(())
}

fn apply_lines(entry: &mut Value, page_lines: &[Vec<String>], keep_portrait: bool) {
    let portrait = entry["segments"]
        .as_array()
        .and_then(|s| s.first())
        .filter(|seg| keep_portrait && seg["ctrl"] == "portrait")
        .cloned();
    let mut segments: Vec<Value> = portrait.into_iter().collect();
    let mut out_pages = Vec::new();
    let mut flat = Vec::new();
    for (p, page) in page_lines.iter().enumerate() {
        if p > 0 {
            segments.push(json!({"code": "0xFD", "ctrl": "wait", "operands": []}));
        }
        for (l, line) in page.iter().enumerate() {
            if l > 0 {
                segments.push(json!({"code": "0xFC", "ctrl": "newline", "operands": []}));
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
    entry["segments"] = Value::Array(segments);
    entry["pages"] = Value::Array(out_pages);
    entry["text"] = Value::String(flat.join("\n"));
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
                let keep = match shorthand.get("keep_portrait") {
                    None => true,
                    Some(Value::Bool(b)) => *b,
                    Some(_) => return Err(Box::new(DialogueError::KeepPortrait)),
                };
                apply_lines(&mut entry, &pages(l)?, keep);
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
        // `replace`: one changed segment, shrunk to its differing middle.
        let (bt, et) = (segment_texts(base), segment_texts(edited));
        let changed: Vec<usize> = (0..bt.len().max(et.len()))
            .filter(|&i| bt.get(i) != et.get(i))
            .collect();
        if bt.len() == et.len()
            && let [i] = changed.as_slice()
            && let (Some(Some(old)), Some(Some(new))) = (bt.get(*i), et.get(*i))
        {
            let prefix = old
                .chars()
                .zip(new.chars())
                .take_while(|(a, b)| a == b)
                .map(|(a, _)| a.len_utf8())
                .sum::<usize>();
            let suffix = old[prefix..]
                .chars()
                .rev()
                .zip(new[prefix..].chars().rev())
                .take_while(|(a, b)| a == b)
                .map(|(a, _)| a.len_utf8())
                .sum::<usize>();
            let (o, n) = (
                &old[prefix..old.len() - suffix],
                &new[prefix..new.len() - suffix],
            );
            if !o.is_empty() {
                candidates.push(json!({ "replace": [[o, n]] }));
            }
            candidates.push(json!({ "replace": [[old, new]] }));
        }
        // `lines`: the edited pages, keeping or dropping the portrait.
        if let Some(edited_pages) = edited["pages"].as_array() {
            let page_lines: Vec<Value> = edited_pages.iter().map(|p| p["lines"].clone()).collect();
            let lines = if page_lines.len() == 1 {
                page_lines[0].clone()
            } else {
                Value::Array(page_lines)
            };
            candidates.push(json!({ "lines": lines }));
            candidates.push(json!({ "lines": lines, "keep_portrait": false }));
        }
        candidates
            .into_iter()
            .filter_map(|c| c.as_object().cloned())
            .find(|c| self.expand(cx, base, c).is_ok_and(|v| v == *edited))
    }
}

/// Why a palette shorthand cannot apply.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PaletteError {
    /// `palette` is not an object of image -> mode.
    Shape,
    /// The image is not a `maps/*.png` path.
    NotMapArt {
        /// The key given.
        image: String,
    },
    /// Mode other than `live` or `baked`.
    UnknownMode {
        /// The image.
        image: String,
    },
    /// `live` needs an index image no pack supplies.
    MissingIndex {
        /// Index path.
        index: String,
    },
    /// `live` with an index image older than the art: the art would be hidden.
    StaleIndex {
        /// Art path.
        image: String,
        /// Index path.
        index: String,
    },
}

impl fmt::Display for PaletteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for PaletteError {}

/// The map-art palette shorthand.
#[derive(Debug, Clone, Copy)]
pub struct PaletteCodec;

/// The conventional index image for `maps/<name>.png`.
#[must_use]
pub fn index_image(image: &str) -> Option<String> {
    let stem = image.strip_prefix("maps/")?.strip_suffix(".png")?;
    (!stem.is_empty() && !stem.contains('/')).then(|| format!("maps/{stem}_indices.png"))
}

impl ShorthandCodec for PaletteCodec {
    fn name(&self) -> &'static str {
        "palette"
    }

    fn keys(&self) -> &'static [&'static str] {
        &["palette"]
    }

    fn writes(&self) -> &'static [&'static str] {
        &["map_update_images"]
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
        let mut redirects = record["map_update_images"]
            .as_object()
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
        record["map_update_images"] = Value::Object(redirects);
        Ok(record)
    }

    fn encode(&self, cx: &CodecCx<'_>, base: &Value, edited: &Value) -> Option<Map<String, Value>> {
        let (b, e) = (base.as_object()?, edited.as_object()?);
        if b.keys()
            .chain(e.keys())
            .any(|k| k != "map_update_images" && b.get(k) != e.get(k))
        {
            return None;
        }
        let empty = Map::new();
        let before = b
            .get("map_update_images")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let after = e
            .get("map_update_images")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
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
        let shorthand: Map<String, Value> = [("palette".to_owned(), Value::Object(palette))]
            .into_iter()
            .collect();
        self.expand(cx, base, &shorthand)
            .ok()
            .filter(|v| v == edited)
            .map(|_| shorthand)
    }
}
