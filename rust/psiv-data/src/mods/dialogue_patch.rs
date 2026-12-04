//! Ergonomic `"replace"` and `"lines"` dialogue shorthands for
//! `dialogue/trees.json` entries, plus exact reverse synthesis during diffing.

use serde_json::{Map, Value, json};

pub(crate) fn is_dialogue_entry(rel_file: &str, path: &[&str]) -> bool {
    rel_file == "dialogue/trees.json"
        && (path == ["trees", "*", "entries", "*"] || path == ["system_messages", "messages", "*"])
}

pub(crate) fn is_tree_dialogue_entry(rel_file: &str, path: &[&str]) -> bool {
    rel_file == "dialogue/trees.json" && path == ["trees", "*", "entries", "*"]
}

/// Expands a newly added dialogue entry from `"$add"`, accepting either a
/// complete `DialogueEntry` object (`id`, `text`, `segments`, `pages`) or the
/// concise `{"id": <n>, "lines": [...]}` shorthand.
pub(crate) fn expand_new_dialogue_entry(
    raw: &Value,
    table_label: &str,
    id_key: &str,
) -> Result<Value, String> {
    let Some(obj) = raw.as_object() else {
        return Err(format!(
            "{table_label}: added record id={id_key} must be a JSON object"
        ));
    };
    if obj.contains_key("replace") {
        return Err(format!(
            "{table_label}: added record id={id_key}: `replace` is only valid when editing an existing entry"
        ));
    }
    if obj.contains_key("keep_portrait") {
        return Err(format!(
            "{table_label}: added record id={id_key}: `keep_portrait` is only valid when editing an existing entry"
        ));
    }
    if obj.contains_key("lines") {
        for forbidden in ["segments", "pages", "text"] {
            if obj.contains_key(forbidden) {
                return Err(format!(
                    "{table_label}: added record id={id_key}: cannot combine `lines` shorthand with `{forbidden}`"
                ));
            }
        }
        for key in obj.keys() {
            if !matches!(key.as_str(), "id" | "lines") {
                return Err(format!(
                    "{table_label}: added record id={id_key}: unknown field `{key}` alongside `lines`"
                ));
            }
        }
        let mut expanded = Map::new();
        expanded.insert("id".to_owned(), obj["id"].clone());
        apply_dialogue_shorthand(&mut expanded, obj)
            .map_err(|detail| format!("{table_label}: added record id={id_key}: {detail}"))?;
        return Ok(Value::Object(expanded));
    }
    Ok(raw.clone())
}

/// Synthesizes concise `{"id": <n>, "lines": [...]}` shorthand for a newly
/// added `dialogue/trees.json` entry whenever it reproduces `segments`,
/// `pages`, and `text` identically (and carries no extra fields); otherwise
/// returns the full record object verbatim.
pub(crate) fn synthesize_new_dialogue_entry(entry_obj: &Map<String, Value>) -> Value {
    let only_canonical_keys = entry_obj
        .keys()
        .all(|k| matches!(k.as_str(), "id" | "text" | "segments" | "pages"));
    if !only_canonical_keys {
        return Value::Object(entry_obj.clone());
    }
    let Some(id_val) = entry_obj.get("id") else {
        return Value::Object(entry_obj.clone());
    };
    let Some(Value::Array(edited_pages)) = entry_obj.get("pages") else {
        return Value::Object(entry_obj.clone());
    };
    if edited_pages.is_empty() {
        return Value::Object(entry_obj.clone());
    }
    let mut page_lines: Vec<Vec<String>> = Vec::with_capacity(edited_pages.len());
    for page in edited_pages {
        let Some(lines) = page.get("lines").and_then(Value::as_array) else {
            return Value::Object(entry_obj.clone());
        };
        let mut row = Vec::with_capacity(lines.len());
        for line in lines {
            let Some(s) = line.as_str() else {
                return Value::Object(entry_obj.clone());
            };
            row.push(s.to_owned());
        }
        page_lines.push(row);
    }
    let lines_val = if page_lines.len() == 1 {
        json!(page_lines[0])
    } else {
        json!(page_lines)
    };
    let mut candidate = Map::new();
    candidate.insert("id".to_owned(), id_val.clone());
    candidate.insert("lines".to_owned(), lines_val);
    let candidate_val = Value::Object(candidate);
    if let Ok(expanded) = expand_new_dialogue_entry(&candidate_val, "", "")
        && expanded.as_object() == Some(entry_obj)
    {
        return candidate_val;
    }
    Value::Object(entry_obj.clone())
}

/// Applies a `"replace"` or `"lines"` dialogue shorthand onto a dialogue entry
/// object, keeping `segments`, `pages`, and `text` consistent.
pub(crate) fn apply_dialogue_shorthand(
    entry: &mut Map<String, Value>,
    patch: &Map<String, Value>,
) -> Result<(), String> {
    // Both shorthands rewrite the same text, so one edit picks one of them;
    // and every pair or page is checked before any text changes.
    if patch.contains_key("replace") && patch.contains_key("lines") {
        return Err(
            "dialogue `replace` and `lines` cannot both edit one entry: `lines` rewrites \
             the text `replace` would change"
                .to_owned(),
        );
    }
    if let Some(replaces) = patch.get("replace") {
        let pairs = parse_replace_pairs(replaces)?;
        for (i, (old, new)) in pairs.into_iter().enumerate() {
            let mut matched = false;
            if let Some(segments) = entry.get_mut("segments").and_then(Value::as_array_mut) {
                for seg in segments {
                    if let Some(text) = seg.get("text").and_then(Value::as_str)
                        && text.contains(old)
                    {
                        let replaced = text.replace(old, new);
                        seg["text"] = Value::String(replaced);
                        matched = true;
                    }
                }
            }
            if let Some(pages) = entry.get_mut("pages").and_then(Value::as_array_mut) {
                for page in pages {
                    if let Some(lines) = page.get_mut("lines").and_then(Value::as_array_mut) {
                        for line in lines {
                            if let Some(s) = line.as_str()
                                && s.contains(old)
                            {
                                *line = Value::String(s.replace(old, new));
                            }
                        }
                    }
                }
            }
            if let Some(text) = entry.get("text").and_then(Value::as_str) {
                entry.insert("text".to_owned(), Value::String(text.replace(old, new)));
            }
            if !matched {
                return Err(format!(
                    "dialogue `replace[{i}]` did not match any text segment: {old:?}"
                ));
            }
        }
    }

    if let Some(lines_val) = patch.get("lines") {
        let keep_portrait = match patch.get("keep_portrait") {
            None => true,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return Err("dialogue `keep_portrait` must be a boolean".to_owned()),
        };
        let pages_lines = parse_dialogue_lines(lines_val)?;
        let leading_portrait = if keep_portrait {
            entry
                .get("segments")
                .and_then(Value::as_array)
                .and_then(|segs| segs.first())
                .filter(|seg| seg.get("ctrl").and_then(Value::as_str) == Some("portrait"))
                .cloned()
        } else {
            None
        };

        let mut new_segments = Vec::new();
        if let Some(p) = leading_portrait {
            new_segments.push(p);
        }
        let mut new_pages = Vec::new();
        let mut flat_lines = Vec::new();
        let page_count = pages_lines.len();
        for (page_idx, page) in pages_lines.iter().enumerate() {
            if page_idx > 0 {
                new_segments.push(json!({"code": "0xFD", "ctrl": "wait", "operands": []}));
            }
            for (line_idx, line) in page.iter().enumerate() {
                if line_idx > 0 {
                    new_segments.push(json!({"code": "0xFC", "ctrl": "newline", "operands": []}));
                }
                new_segments.push(json!({"text": line}));
                flat_lines.push(line.as_str());
            }
            let end = if page_idx + 1 < page_count {
                "wait"
            } else {
                "end"
            };
            let mut page_obj = Map::new();
            page_obj.insert("lines".to_owned(), json!(page));
            page_obj.insert("end".to_owned(), json!(end));
            new_pages.push(Value::Object(page_obj));
        }

        entry.insert("segments".to_owned(), Value::Array(new_segments));
        entry.insert("pages".to_owned(), Value::Array(new_pages));
        entry.insert("text".to_owned(), Value::String(flat_lines.join("\n")));
    }

    Ok(())
}

/// The `[old, new]` pairs of a `replace` shorthand, each checked: an empty
/// `old` matches between every character and would splice `new` throughout.
fn parse_replace_pairs(value: &Value) -> Result<Vec<(&str, &str)>, String> {
    let pairs = value.as_array().ok_or_else(|| {
        "dialogue `replace` must be an array of [old, new] string pairs".to_owned()
    })?;
    pairs
        .iter()
        .enumerate()
        .map(|(i, pair)| {
            let arr = pair.as_array().ok_or_else(|| {
                format!("dialogue `replace[{i}]` must be a 2-element [old, new] array")
            })?;
            if arr.len() != 2 {
                return Err(format!(
                    "dialogue `replace[{i}]` must have exactly 2 elements"
                ));
            }
            let old = arr[0]
                .as_str()
                .ok_or_else(|| format!("dialogue `replace[{i}][0]` must be a string"))?;
            let new = arr[1]
                .as_str()
                .ok_or_else(|| format!("dialogue `replace[{i}][1]` must be a string"))?;
            if old.is_empty() {
                return Err(format!(
                    "dialogue `replace[{i}][0]` is empty; name the text to replace"
                ));
            }
            Ok((old, new))
        })
        .collect()
}

fn parse_dialogue_lines(value: &Value) -> Result<Vec<Vec<String>>, String> {
    let arr = value
        .as_array()
        .ok_or_else(|| "dialogue `lines` must be an array of strings or pages".to_owned())?;
    if arr.is_empty() {
        return Err("dialogue `lines` must not be empty".to_owned());
    }
    if arr.iter().all(Value::is_string) {
        let lines: Vec<String> = arr
            .iter()
            .map(|v| v.as_str().unwrap_or_default().to_owned())
            .collect();
        return Ok(vec![lines]);
    }
    let mut pages = Vec::with_capacity(arr.len());
    for (i, page) in arr.iter().enumerate() {
        let sub = page
            .as_array()
            .ok_or_else(|| format!("dialogue `lines[{i}]` must be an array of strings"))?;
        if sub.is_empty() {
            return Err(format!(
                "dialogue `lines[{i}]` is an empty page; a page holds at least one line"
            ));
        }
        let mut lines = Vec::with_capacity(sub.len());
        for (j, line) in sub.iter().enumerate() {
            let s = line
                .as_str()
                .ok_or_else(|| format!("dialogue `lines[{i}][{j}]` must be a string"))?;
            lines.push(s.to_owned());
        }
        pages.push(lines);
    }
    Ok(pages)
}

/// Attempts to express a dialogue entry diff using `"replace"` or `"lines"`
/// shorthand so editing dialogue text never dumps retail `segments`/`pages`
/// arrays. Verifies exact equivalence of `segments`, `pages`, and `text`.
pub(crate) fn synthesize_dialogue_shorthand(
    base_obj: &Map<String, Value>,
    edited_obj: &Map<String, Value>,
) -> Option<Map<String, Value>> {
    if base_obj.get("segments") == edited_obj.get("segments")
        && base_obj.get("pages") == edited_obj.get("pages")
    {
        return None;
    }

    let shorthand_matches = |candidate: &Map<String, Value>| -> bool {
        let mut trial = base_obj.clone();
        apply_dialogue_shorthand(&mut trial, candidate).is_ok()
            && trial.get("segments") == edited_obj.get("segments")
            && trial.get("pages") == edited_obj.get("pages")
            && trial.get("text") == edited_obj.get("text")
    };

    // 1. Prefer `"replace"` when segment structure is unchanged and only text runs changed.
    if let (Some(Value::Array(base_segs)), Some(Value::Array(edited_segs))) =
        (base_obj.get("segments"), edited_obj.get("segments"))
        && base_segs.len() == edited_segs.len()
    {
        let mut pairs = Vec::new();
        let mut only_text_changed = true;
        for (b, e) in base_segs.iter().zip(edited_segs.iter()) {
            if b == e {
                continue;
            }
            let (Some(bo), Some(eo)) = (b.as_object(), e.as_object()) else {
                only_text_changed = false;
                break;
            };
            if bo.len() != 1 || eo.len() != 1 {
                only_text_changed = false;
                break;
            }
            let (Some(bt), Some(et)) = (
                bo.get("text").and_then(Value::as_str),
                eo.get("text").and_then(Value::as_str),
            ) else {
                only_text_changed = false;
                break;
            };
            let pair = json!([bt, et]);
            if !pairs.contains(&pair) {
                pairs.push(pair);
            }
        }
        if only_text_changed && !pairs.is_empty() {
            let mut candidate = Map::new();
            candidate.insert("replace".to_owned(), Value::Array(pairs));
            if shorthand_matches(&candidate) {
                return Some(candidate);
            }
        }
    }

    // 2. Otherwise try `"lines"` (preserving leading portrait if present, else `keep_portrait: false`).
    if let Some(Value::Array(edited_pages)) = edited_obj.get("pages")
        && !edited_pages.is_empty()
    {
        let mut page_lines: Vec<Vec<String>> = Vec::with_capacity(edited_pages.len());
        let mut ok = true;
        for page in edited_pages {
            let Some(lines) = page.get("lines").and_then(Value::as_array) else {
                ok = false;
                break;
            };
            let mut row = Vec::with_capacity(lines.len());
            for line in lines {
                let Some(s) = line.as_str() else {
                    ok = false;
                    break;
                };
                row.push(s.to_owned());
            }
            if !ok {
                break;
            }
            page_lines.push(row);
        }
        if ok {
            let lines_val = if page_lines.len() == 1 {
                json!(page_lines[0])
            } else {
                json!(page_lines)
            };
            let mut keep = Map::new();
            keep.insert("lines".to_owned(), lines_val.clone());
            if shorthand_matches(&keep) {
                return Some(keep);
            }
            let mut drop_portrait = Map::new();
            drop_portrait.insert("lines".to_owned(), lines_val);
            drop_portrait.insert("keep_portrait".to_owned(), Value::Bool(false));
            if shorthand_matches(&drop_portrait) {
                return Some(drop_portrait);
            }
        }
    }

    None
}
