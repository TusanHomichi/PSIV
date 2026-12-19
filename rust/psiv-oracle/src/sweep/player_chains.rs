//! Source-chain derivation for the player's ledger; no ROM records live here.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use crate::force::read_text_lf;

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_label_def(line: &str) -> Option<&str> {
    let label = line.strip_suffix(':')?;
    let bytes = label.as_bytes();
    if bytes.is_empty()
        || !is_ident_start(bytes[0])
        || !bytes[1..].iter().copied().all(is_ident_char)
    {
        return None;
    }
    Some(label)
}

fn parse_battle_obj_group(label: &str) -> bool {
    let Some(rest) = label.strip_prefix("BattleObjsGroup") else {
        return false;
    };
    let Some(digits) = rest.strip_suffix("Ptrs") else {
        return false;
    };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn parse_dc_l_comment_id(line: &str) -> Option<(&str, i64)> {
    let rest = line.trim_start().strip_prefix("dc.l")?;
    let rest = rest
        .strip_prefix(|c: char| c.is_ascii_whitespace())?
        .trim_start();
    let (sym, after_sym) = rest.split_once(';')?;
    let sym = sym.trim();
    if sym.is_empty() || !sym.bytes().all(is_ident_char) {
        return None;
    }
    let id_tok = after_sym.split_whitespace().next()?;
    let id = parse_asm_id(id_tok)?;
    Some((sym, id))
}

fn parse_dc_w_offset_comment_id<'a>(line: &'a str, base: &str) -> Option<(&'a str, i64)> {
    let rest = line.trim_start().strip_prefix("dc.w")?;
    let rest = rest
        .strip_prefix(|c: char| c.is_ascii_whitespace())?
        .trim_start();
    let (expr, after_expr) = rest.split_once(';')?;
    let expr = expr.trim();
    let target = expr.strip_suffix(&format!("-{base}"))?;
    if target.is_empty() || !target.bytes().all(is_ident_char) {
        return None;
    }
    let id_tok = after_expr.split_whitespace().next()?;
    let id = parse_asm_id(id_tok)?;
    Some((target, id))
}

fn parse_dc_w_offset(line: &str, base: &str) -> Option<String> {
    let rest = line.trim_start().strip_prefix("dc.w")?;
    let rest = rest
        .strip_prefix(|c: char| c.is_ascii_whitespace())?
        .trim_start();
    let expr = rest.split(';').next()?.trim();
    let target = expr.strip_suffix(&format!("-{base}"))?;
    if target.is_empty() || !target.bytes().all(is_ident_char) {
        return None;
    }
    Some(target.to_owned())
}

fn parse_asm_id(tok: &str) -> Option<i64> {
    if let Some(hex) = tok.strip_prefix('$') {
        if hex.is_empty()
            || !hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
        {
            return None;
        }
        i64::from_str_radix(hex, 16).ok()
    } else if !tok.is_empty() && tok.bytes().all(|b| b.is_ascii_digit()) {
        tok.parse::<i64>().ok()
    } else {
        None
    }
}

/// Extract all `move.w #$HEX, d0|d1|(a1)` immediate hex values in order.
fn find_move_w_objects(body: &str) -> Vec<i64> {
    let mut found = Vec::new();
    let mut rest = body;
    while let Some(idx) = rest.find("move.w") {
        let after = &rest[idx + 6..];
        let trimmed = after.trim_start();
        if let Some(imm) = trimmed.strip_prefix("#$") {
            let hex_len = imm
                .bytes()
                .take_while(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
                .count();
            if hex_len > 0 {
                let after_hex = imm[hex_len..].trim_start();
                if let Some(after_comma) = after_hex.strip_prefix(',') {
                    let dest = after_comma.trim_start();
                    let valid_dest = dest.starts_with("(a1)")
                        || (dest.starts_with("d0")
                            && !dest.as_bytes().get(2).is_some_and(|&b| is_ident_char(b)))
                        || (dest.starts_with("d1")
                            && !dest.as_bytes().get(2).is_some_and(|&b| is_ident_char(b)));
                    if valid_dest && let Ok(val) = i64::from_str_radix(&imm[..hex_len], 16) {
                        found.push(val);
                    }
                }
            }
        }
        rest = after;
    }
    found
}

/// Parsed `ps4.asm` label, battle-object, and effect dispatch index.
pub struct Chains {
    pub lines: Vec<String>,
    pub labels: BTreeMap<String, usize>,
    pub objects: BTreeMap<i64, String>,
    pub effects: BTreeMap<i64, String>,
}

impl Chains {
    /// Parse labels, battle object tables, and `AbilityEffectsOffs` from `path`.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = read_text_lf(path).map_err(|err| err.to_string())?;
        let lines: Vec<String> = text.lines().map(str::to_owned).collect();
        let mut labels = BTreeMap::new();
        for (idx, line) in lines.iter().enumerate() {
            if let Some(label) = is_label_def(line) {
                labels.insert(label.to_owned(), idx + 1);
            }
        }
        let mut objects: BTreeMap<i64, String> = BTreeMap::new();
        for (label, &start) in &labels {
            if !parse_battle_obj_group(label) {
                continue;
            }
            for line in &lines[start..] {
                if is_label_def(line).is_some() {
                    break;
                }
                if let Some((sym, id)) = parse_dc_l_comment_id(line)
                    && labels.contains_key(sym)
                {
                    if objects.contains_key(&id) {
                        return Err(format!("duplicate battle object ${id:X}"));
                    }
                    objects.insert(id, sym.to_owned());
                }
            }
        }
        let mut effects = BTreeMap::new();
        let start = *labels
            .get("AbilityEffectsOffs")
            .ok_or_else(|| format!("{}: missing AbilityEffectsOffs", path.display()))?;
        let end = labels
            .get("AbilityEffect_None")
            .ok_or_else(|| format!("{}: missing AbilityEffect_None", path.display()))?
            .saturating_sub(1);
        for line in lines.get(start..end).unwrap_or(&[]) {
            if let Some((target, id)) = parse_dc_w_offset_comment_id(line, "AbilityEffectsOffs") {
                effects.insert(id, target.to_owned());
            }
        }
        Ok(Self {
            lines,
            labels,
            objects,
            effects,
        })
    }

    /// Format a label citation with its 1-based `ps4.asm` line number.
    pub fn cite(&self, label: &str) -> Result<String, String> {
        let line = self
            .labels
            .get(label)
            .ok_or_else(|| format!("missing label {label}"))?;
        Ok(format!("`{label}` (ps4.asm:{line})"))
    }

    /// Read `count` relative `dc.w <target>-<label>` entries starting at `label`.
    pub fn table(&self, label: &str, count: usize) -> Result<Vec<String>, String> {
        let start = *self
            .labels
            .get(label)
            .ok_or_else(|| format!("missing table label {label}"))?;
        let mut found = Vec::with_capacity(count);
        for line in &self.lines[start..] {
            if let Some(target) = parse_dc_w_offset(line, label) {
                found.push(target);
                if found.len() == count {
                    return Ok(found);
                }
            }
        }
        Err(format!("{label}: expected {count} entries"))
    }

    /// Extract the body of a routine starting at `label` until the next `prefix*:` label.
    pub fn body(&self, label: &str, prefix: &str) -> Result<String, String> {
        let start = *self
            .labels
            .get(label)
            .ok_or_else(|| format!("missing label {label}"))?;
        let end = (start..self.lines.len())
            .find(|&i| self.lines[i].starts_with(prefix) && self.lines[i].ends_with(':'))
            .unwrap_or_else(|| (start + 30).min(self.lines.len()));
        Ok(self.lines[start..end].join("\n"))
    }

    /// Derive the animation object citation chain for `entry`.
    pub fn animation(&self, entry: &str, prefix: &str) -> Result<String, String> {
        let body = self.body(entry, prefix)?;
        let labels: Vec<String> = match entry {
            "SkillObj_DblSlash" => vec![
                "BattleObj_DblSlash1".to_owned(),
                "BattleObj_DblSlash2".to_owned(),
                "DblSlash_SecondAttack".to_owned(),
            ],
            "SkillObj_Disrupt" => vec!["BattleObj_Disrupt".to_owned()],
            "TechObj_Feeve" => vec!["BattleObj_BuffLight".to_owned()],
            _ => {
                let mut seen = Vec::new();
                for id in find_move_w_objects(&body) {
                    if let Some(sym) = self.objects.get(&id)
                        && !seen.contains(sym)
                    {
                        seen.push(sym.clone());
                    }
                }
                if seen.is_empty() {
                    return Err(format!("no animation object for {entry}"));
                }
                seen
            }
        };
        let mut parts = Vec::with_capacity(1 + labels.len());
        parts.push(self.cite(entry)?);
        for label in &labels {
            parts.push(self.cite(label)?);
        }
        Ok(parts.join(" -> "))
    }

    /// Derive the 10-column markdown row for one technique or skill record.
    pub fn row(&self, kind: &str, record: &Value) -> Result<Vec<String>, String> {
        let id = record
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| "ability record missing integer id".to_owned())?;
        let display_name = record
            .get("display_name")
            .and_then(Value::as_str)
            .ok_or_else(|| "ability record missing display_name".to_owned())?;
        let targeting = record
            .get("targeting")
            .ok_or_else(|| "ability record missing targeting".to_owned())?;
        let raw_target = targeting.get("raw").and_then(Value::as_i64).unwrap_or(0);
        let target_label = targeting
            .get("target")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("range {}", raw_target & 15));

        if kind == "technique" && id > 38 {
            let label = if id == 39 {
                "Win_TechActionNotRyuka"
            } else {
                "Win_TechActionNotHinas"
            };
            let cited = self.cite(label)?;
            return Ok(vec![
                kind.to_owned(),
                id.to_string(),
                display_name.to_owned(),
                cited.clone(),
                cited,
                target_label,
                "field travel".to_owned(),
                "-".to_owned(),
                "-".to_owned(),
                "-".to_owned(),
            ]);
        }

        let (table, count, prefix) = if kind == "technique" {
            ("CharTech_TechObjsOffs", 38usize, "TechObj_")
        } else {
            ("CharSkill_SkillObjsOffs", 55usize, "SkillObj_")
        };
        let entries = self.table(table, count)?;
        let entry_idx = if kind == "technique" {
            (id - 1) as usize
        } else {
            id as usize
        };
        let entry = entries
            .get(entry_idx)
            .ok_or_else(|| format!("{kind} {id} out of {table} range"))?;
        let effect = record
            .get("effect_id")
            .and_then(Value::as_i64)
            .ok_or_else(|| "ability record missing effect_id".to_owned())?;
        let effect_label = self
            .effects
            .get(&effect)
            .ok_or_else(|| format!("unknown effect_id {effect}"))?;
        let mut chain: Vec<&str> = vec![
            if kind == "technique" {
                "GetTechEffectAndRange"
            } else {
                "GetSkillEffectAndRange"
            },
            effect_label.as_str(),
        ];
        if effect == 1 {
            chain.push(if kind == "technique" {
                "loc_281E"
            } else {
                "loc_2836"
            });
            chain.push("loc_266C");
        } else if matches!(effect, 15 | 18 | 23) {
            chain.push(if kind == "technique" {
                "loc_2EC4"
            } else {
                "loc_2ED8"
            });
            chain.push("loc_2F02");
            if effect == 15 {
                chain.push("loc_2F40");
            }
        }
        let class = match effect {
            1 => "damage",
            2 => "instant death",
            3 => "attack down",
            6 => "agility down",
            7 => "sleep",
            8 => "tech seal",
            9 => "attack up",
            10 => "defence up",
            11 => "mental defence up",
            12 => "agility up",
            13 => "resistance byte",
            14 => "wake characters",
            15 => "TP restoration",
            18 => "HP healing",
            19 => "cure poison",
            20 => "cure paralysis",
            21 => "quarter revival",
            22 => "full revival",
            23 => "heal and revive humans",
            38 => "dexterity up",
            _ => return Err(format!("unclassified player ability effect_id {effect}")),
        };
        let mut cited_chain = Vec::with_capacity(chain.len());
        for label in chain {
            cited_chain.push(self.cite(label)?);
        }
        Ok(vec![
            kind.to_owned(),
            id.to_string(),
            display_name.to_owned(),
            cited_chain.join(" -> "),
            self.animation(entry, prefix)?,
            target_label,
            class.to_owned(),
            "-".to_owned(),
            "-".to_owned(),
            "-".to_owned(),
        ])
    }
}
