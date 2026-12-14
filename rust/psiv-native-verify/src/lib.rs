//! Native observation contracts. Image decoding and pixel comparisons stay with
//! the image-library caller; schema, recorded state and file identity live here.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub mod ending_credits;
pub mod ending_staff;
pub mod identity;
pub mod memory_verdict;
pub mod native_rss;

/// What the staff and credits endings share: pinned oracle frames, ordered
/// observations, exact comparisons and the verdict that records them. Each
/// ending module holds only its pairs, inputs and per-phase state checks.
mod ending_shared {
    use std::path::Path;

    use serde_json::{Value, json};

    use crate::{Result, array, number, require, sha256};

    /// One oracle frame an ending compares a native capture against.
    pub(crate) trait Frame {
        fn label(&self) -> &'static str;
        fn frame(&self) -> u64;
        fn digest(&self) -> &'static str;
    }

    /// An ending's comparison contract.
    pub(crate) struct Ending<P: 'static> {
        /// How messages name it: `staff`, `credits`.
        pub kind: &'static str,
        /// How many pairs it has, in words, as messages give it.
        pub count: &'static str,
        pub tape: &'static str,
        pub region: [u64; 4],
        pub pairs: &'static [P],
        /// The native capture the negative control compares against the
        /// oracle frame of another phase.
        pub control_label: &'static str,
        pub control_frame: u64,
        /// The control's name in its error, and the verdict key its report
        /// is recorded under.
        pub control: &'static str,
        pub control_key: &'static str,
        /// Files under the source root whose SHA-256 the verdict records.
        pub inputs: [&'static str; 5],
        /// The ending's own checks of one observation, by index and pair.
        pub phase: fn(usize, &Value, &P) -> Result<()>,
    }

    pub(crate) fn read(path: &Path) -> Result<Vec<u8>> {
        std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))
    }

    pub(crate) fn pinned(path: &Path, expected: &str) -> Result<()> {
        require(
            sha256(&read(path)?) == expected,
            &format!("oracle identity changed: {}", path.display()),
        )
    }

    fn directory(request: &Value) -> Result<&Path> {
        Ok(Path::new(
            request["directory"].as_str().ok_or("missing directory")?,
        ))
    }

    impl<P: Frame> Ending<P> {
        pub fn plan(&self) -> Value {
            json!({
                "tape": self.tape,
                "patches": ["7200:FFFFECA8:8021", "7200:FFFFEC20:000C"],
                "pairs": self.pairs.iter().map(|p| json!({"label":p.label(),"frame":p.frame()})).collect::<Vec<_>>(),
                "region": self.region,
                "negative_control": {"native_label":self.control_label,"oracle_frame":self.control_frame}
            })
        }

        /// Check regenerated oracle bytes before allowing a native run.
        pub fn oracle_identity(&self, directory: &Path) -> Result<()> {
            for pair in self.pairs {
                pinned(
                    &directory.join(format!("frame_{}.png", pair.frame())),
                    pair.digest(),
                )?;
            }
            Ok(())
        }

        pub fn validate_observations(&self, captures: &Value) -> Result<()> {
            let kind = self.kind;
            let rows = array(captures)?;
            require(
                rows.len() == self.pairs.len(),
                &format!("expected all {} {kind} observations", self.count),
            )?;
            let mut previous = 0;
            for (index, (row, pair)) in rows.iter().zip(self.pairs).enumerate() {
                require(
                    row["label"].as_str() == Some(pair.label()),
                    &format!("missing or reordered {kind} observations"),
                )?;
                let tick = number(&row["tick"]).ok_or("invalid native observation tick")?;
                require(
                    tick > previous,
                    &format!("{kind} ticks must be positive and strictly increasing"),
                )?;
                (self.phase)(index, row, pair)?;
                let viewport = array(&row["viewport"])?;
                require(
                    viewport.len() == 2
                        && number(&viewport[0]) == Some(1280)
                        && number(&viewport[1]) == Some(800),
                    &format!("{kind} viewport must be 1280x800"),
                )?;
                previous = tick;
            }
            Ok(())
        }

        pub fn observations(&self, directory: &Path) -> Result<Value> {
            let captures: Value = serde_json::from_slice(&read(&directory.join("captures.json"))?)
                .map_err(|error| error.to_string())?;
            self.validate_observations(&captures)?;
            Ok(captures)
        }

        pub fn validate_comparisons(
            &self,
            comparisons: &Value,
            negative: &Value,
            leaks: &Value,
        ) -> Result<()> {
            let kind = self.kind;
            require(array(leaks)?.is_empty(), "Godot reported exit leaks")?;
            let rows = array(comparisons)?;
            require(
                rows.len() == self.pairs.len(),
                &format!("expected all {} {kind} comparisons", self.count),
            )?;
            for (row, pair) in rows.iter().zip(self.pairs) {
                require(
                    row["label"].as_str() == Some(pair.label()),
                    &format!("missing or reordered {kind} comparisons"),
                )?;
                // psiv-compare emits six decimal places. Missing/malformed
                // metrics and any nonzero difference are failures, not absent
                // observations.
                require(
                    row["rmse"].as_str() == Some("0.000000"),
                    &format!(
                        "{kind} {} is not an exact match: {}",
                        pair.label(),
                        row["rmse"]
                    ),
                )?;
                require(
                    row["comparison"].as_str().is_some_and(|s| !s.is_empty()),
                    "missing comparison report",
                )?;
            }
            let rejected = negative["rmse"]
                .as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .is_some_and(|rmse| rmse.is_finite() && rmse > 0.0);
            require(
                rejected,
                &format!("{} negative control was not rejected", self.control),
            )?;
            require(
                negative["comparison"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty()),
                "missing negative-control report",
            )
        }

        /// All acceptance policy and file identities are decided here. Errors
        /// exit nonzero through the JSON bridge; Python never interprets a
        /// verdict.
        pub fn verify(&self, request: &Value) -> Result<Value> {
            let directory = directory(request)?;
            let root = Path::new(request["root"].as_str().ok_or("missing source root")?);
            self.oracle_identity(&directory.join("oracle"))?;
            let captures = self.observations(directory)?;
            self.validate_comparisons(
                &request["comparisons"],
                &request["negative_control"],
                &request["exit_leaks"],
            )?;
            let mut results = Vec::new();
            for ((native, pair), comparison) in array(&captures)?
                .iter()
                .zip(self.pairs)
                .zip(array(&request["comparisons"])?)
            {
                let mut row = native
                    .as_object()
                    .ok_or_else(|| format!("{} observation must be an object", self.kind))?
                    .clone();
                row.insert("oracle_frame".into(), json!(pair.frame()));
                row.insert("oracle_sha256".into(), json!(pair.digest()));
                row.insert(
                    "capture_sha256".into(),
                    json!(sha256(&read(
                        &directory.join(format!("{}.png", pair.label()))
                    )?)),
                );
                row.insert("rmse".into(), comparison["rmse"].clone());
                row.insert("comparison".into(), comparison["comparison"].clone());
                results.push(Value::Object(row));
            }
            let mut inputs = serde_json::Map::new();
            for name in self.inputs {
                inputs.insert(name.into(), json!(sha256(&read(&root.join(name))?)));
            }
            let mut verdict = serde_json::Map::new();
            verdict.insert("pass".into(), json!(true));
            verdict.insert("git".into(), request["metadata"]["git"].clone());
            verdict.insert("inputs".into(), Value::Object(inputs));
            verdict.insert("run_root".into(), request["metadata"]["run_root"].clone());
            verdict.insert("region".into(), json!(self.region));
            verdict.insert("results".into(), json!(results));
            verdict.insert(self.control_key.into(), request["negative_control"].clone());
            verdict.insert("elapsed_s".into(), request["metadata"]["elapsed_s"].clone());
            Ok(Value::Object(verdict))
        }

        /// The bridge's `ending-<kind>[-plan|-oracle|-observations]`
        /// operations, by the part after `ending-<kind>`.
        pub fn exchange(&self, operation: &str, request: &Value) -> Result<Value> {
            match operation {
                "-plan" => Ok(self.plan()),
                "-oracle" => {
                    self.oracle_identity(directory(request)?)?;
                    Ok(json!({"pass":true}))
                }
                "-observations" => self.observations(directory(request)?),
                "" => self.verify(request),
                _ => Err("unknown native verification operation".into()),
            }
        }
    }

    #[cfg(test)]
    pub(crate) mod test_contract {
        use super::*;

        pub(crate) fn ok_comparisons<P: Frame>(ending: &Ending<P>) -> Value {
            json!(
                ending
                    .pairs
                    .iter()
                    .map(|p| json!({
                        "label": p.label(),
                        "rmse": "0.000000",
                        "comparison": "Rust comparison report"
                    }))
                    .collect::<Vec<_>>()
            )
        }

        pub(crate) fn assert_observations_contract<P: Frame>(
            ending: &Ending<P>,
            valid: impl Fn() -> Value,
            required_fields: &[&str],
            swap: (usize, usize),
            mut_index: usize,
            bad_values: &[(&str, Value)],
        ) {
            assert!(ending.validate_observations(&valid()).is_ok());
            for field in required_fields {
                let mut bad = valid();
                bad[mut_index].as_object_mut().unwrap().remove(*field);
                assert!(
                    ending.validate_observations(&bad).is_err(),
                    "missing {field}"
                );
            }
            let first = valid()[0].clone();
            for bad in [Value::Null, json!([]), json!([first])] {
                assert!(ending.validate_observations(&bad).is_err());
            }
            let mut reordered = valid();
            reordered.as_array_mut().unwrap().swap(swap.0, swap.1);
            assert!(ending.validate_observations(&reordered).is_err());
            for (field, wrong) in bad_values {
                let mut bad = valid();
                bad[mut_index][*field] = wrong.clone();
                assert!(
                    ending.validate_observations(&bad).is_err(),
                    "{field}: {bad}"
                );
            }
        }

        pub(crate) fn assert_comparisons_contract<P: Frame>(
            ending: &Ending<P>,
            negative: &Value,
            rmse_index: usize,
        ) {
            let valid = ok_comparisons(ending);
            assert!(
                ending
                    .validate_comparisons(&valid, negative, &json!([]))
                    .is_ok()
            );
            for metric in [
                Value::Null,
                json!(0),
                json!("0"),
                json!("0.000001"),
                json!("NaN"),
            ] {
                let mut bad = valid.clone();
                bad[rmse_index]["rmse"] = metric;
                assert!(
                    ending
                        .validate_comparisons(&bad, negative, &json!([]))
                        .is_err()
                );
            }
            let mut reordered = valid.clone();
            reordered.as_array_mut().unwrap().swap(1, 2);
            assert!(
                ending
                    .validate_comparisons(&reordered, negative, &json!([]))
                    .is_err()
            );
            assert!(
                ending
                    .validate_comparisons(&json!([]), negative, &json!([]))
                    .is_err()
            );
            let mut missing_report = valid;
            missing_report[0]["comparison"] = json!("");
            assert!(
                ending
                    .validate_comparisons(&missing_report, negative, &json!([]))
                    .is_err()
            );
        }

        pub(crate) fn assert_negative_control_contract<P: Frame>(ending: &Ending<P>) {
            let valid = ok_comparisons(ending);
            for metric in [
                Value::Null,
                json!(0),
                json!("0.000000"),
                json!("-1"),
                json!("NaN"),
                json!("inf"),
                json!("not a metric"),
            ] {
                let bad = json!({"rmse": metric, "comparison": "report"});
                assert!(
                    ending
                        .validate_comparisons(&valid, &bad, &json!([]))
                        .is_err()
                );
            }
            for leaks in [json!(["leak"]), Value::Null] {
                assert!(
                    ending
                        .validate_comparisons(
                            &valid,
                            &json!({"rmse": "1.0", "comparison": "r"}),
                            &leaks
                        )
                        .is_err()
                );
            }
        }

        pub(crate) fn assert_bridge_contract(
            prefix: &str,
            pairs: usize,
            region: Value,
            tape: &str,
            scratch: &str,
            valid_captures: &Value,
            bad_payloads: &[&str],
        ) {
            let plan = crate::exchange(&json!({"operation": format!("{prefix}-plan")})).unwrap();
            assert_eq!(plan["pairs"].as_array().unwrap().len(), pairs);
            assert_eq!(plan["region"], region);
            assert_eq!(plan["tape"], tape);
            let directory = psiv_testkit::scratch_dir(scratch);
            let file = directory.join("captures.json");
            std::fs::write(&file, valid_captures.to_string()).unwrap();
            let request = json!({
                "operation": format!("{prefix}-observations"),
                "directory": directory.path()
            });
            assert_eq!(&crate::exchange(&request).unwrap(), valid_captures);
            for bad in bad_payloads {
                std::fs::write(&file, bad).unwrap();
                assert!(crate::exchange(&request).is_err());
            }
        }
    }
}

type Result<T> = std::result::Result<T, String>;

pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut out, b| {
            write!(out, "{b:02x}").expect("write String");
            out
        })
}

fn array(v: &Value) -> Result<&Vec<Value>> {
    v.as_array().ok_or_else(|| "expected an array".into())
}

// Godot's JSON state serializes integer-valued Variant numbers as floats.
// Request/result frame addresses deliberately use strict JSON integers instead.
fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        let n = v.as_f64()?;
        (n >= 0.0 && n < u64::MAX as f64 && n.fract() == 0.0).then_some(n as u64)
    })
}

fn require(ok: bool, message: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(message.into()) }
}

/// Validate the manifest before paths or frame addresses reach Godot.
pub fn requests(input: &Value, tape_sha256: Option<&str>) -> Result<Value> {
    let entries = if let Some(obj) = input.as_object() {
        let hash = obj.get("tape_sha256").and_then(Value::as_str);
        require(
            obj.len() == 2
                && obj.contains_key("requests")
                && hash.is_some_and(|s| {
                    s.len() == 64
                        && s.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
                && hash == tape_sha256,
            "observation manifest does not name this tape SHA-256",
        )?;
        &input["requests"]
    } else {
        input
    };
    let rows = array(entries)?;
    require(
        !rows.is_empty(),
        "observations must be a non-empty JSON array",
    )?;
    let mut previous = 0;
    let mut labels = BTreeSet::new();
    for row in rows {
        let obj = row.as_object().ok_or("observation needs an object")?;
        require(
            obj.keys()
                .all(|k| matches!(k.as_str(), "frame" | "label" | "capture")),
            "unknown observation field",
        )?;
        let frame = row["frame"]
            .as_u64()
            .ok_or("observation frames must be positive ascending integers")?;
        require(
            frame > 0 && frame >= previous,
            "observation frames must be positive ascending integers",
        )?;
        let label = row["label"].as_str().ok_or("observation needs a label")?;
        require(
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                && labels.insert(label),
            "observation labels must be unique safe artifact names",
        )?;
        require(
            obj.get("capture").is_none_or(Value::is_boolean),
            "observation capture must be a boolean",
        )?;
        previous = frame;
    }
    Ok(entries.clone())
}

/// A successful process cannot hide an omitted, misaddressed or changed product.
pub fn receipt(wanted: &Value, report: &Value, directory: &Path) -> Result<()> {
    let rows = array(wanted)?;
    if rows.is_empty() {
        return Ok(());
    }
    requests(wanted, None)?;
    let actual = array(&report["observations"])?;
    require(rows.len() == actual.len(), "missing observation results")?;
    for (want, got) in rows.iter().zip(actual) {
        require(
            got["label"] == want["label"]
                && got["frame"].as_u64().is_some()
                && got["frame"] == want["frame"],
            "observation result label/frame mismatch",
        )?;
        let state = got["state"]
            .as_object()
            .ok_or("missing observation state")?;
        require(
            state.contains_key("map") && state.contains_key("cell"),
            "missing observation map/cell",
        )?;
        if want["capture"].as_bool() == Some(true) {
            let path = directory.join(format!("{}.png", want["label"].as_str().unwrap()));
            // A path JSON cannot spell can match no reported capture.
            let expected = path.to_str().ok_or("capture path is not UTF-8")?;
            require(
                got["capture"].as_str() == Some(expected),
                "capture path mismatch",
            )?;
            let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            require(
                !bytes.is_empty()
                    && got["capture_file_sha256"].as_str() == Some(sha256(&bytes).as_str()),
                "capture file SHA-256 mismatch",
            )?;
        }
    }
    Ok(())
}

fn observations(native: &Value) -> Result<BTreeMap<&str, &Value>> {
    let mut rows = BTreeMap::new();
    for row in array(&native["observations"])? {
        let label = row["label"].as_str().ok_or("missing observation label")?;
        require(
            rows.insert(label, row).is_none(),
            "duplicate observation label",
        )?;
    }
    Ok(rows)
}

/// The capture observation `label` wrote: a path whose file is `<label>.png`,
/// as [`receipt`] names it, never a missing, foreign or non-text capture.
fn capture<'a>(row: &'a Value, label: &str) -> Result<&'a str> {
    let file = format!("{label}.png");
    row["capture"]
        .as_str()
        .filter(|path| Path::new(path).file_name().and_then(|name| name.to_str()) == Some(&file))
        .ok_or_else(|| format!("{label} capture is missing or is not {file}"))
}

fn indices(rows: &Value) -> Result<BTreeSet<u64>> {
    let rows = array(rows)?;
    let set: BTreeSet<_> = rows
        .iter()
        .map(|v| number(v).ok_or("invalid resident index".into()))
        .collect::<Result<_>>()?;
    require(
        rows.len() == 7 && set.len() == 7,
        "expected seven distinct active resident indices",
    )?;
    Ok(set)
}

/// US MapDataMan_ChkZemaNormal ($051E56): all restored active residents must
/// receive their extracted replacement sheets, alongside the live palette copy.
pub fn zema(native: &Value, map: &Value) -> Result<Value> {
    let rows = observations(native)?;
    let row = |label: &str| {
        rows.get(label)
            .copied()
            .ok_or_else(|| format!("missing {label}"))
    };
    let mut pages = BTreeSet::new();
    let mut frames = Vec::new();
    let mut captures = Vec::new();
    for n in 1..=50 {
        let label = format!("zema-page-{n:02}");
        let r = row(&label)?;
        let page = &r["state"]["dialogue_page"];
        require(
            number(&r["state"]["map"]) == Some(0x24)
                && page["ready"] == true
                && page.get("tree").is_some()
                && page.get("lines").is_some(),
            "Zema page is not a ready page in Zema",
        )?;
        pages.insert(
            serde_json::to_string(&(page["tree"].clone(), page["lines"].clone()))
                .map_err(|e| e.to_string())?,
        );
        frames.push(r["frame"].as_u64().ok_or("invalid Zema page frame")?);
        captures.push(json!({"label":label,"path":capture(r, &label)?}));
    }
    require(
        pages.len() == 50 && frames.windows(2).all(|p| p[0] < p[1]),
        "Zema must have 50 distinct pages at increasing tape frames",
    )?;
    for (label, y) in [("igglanova-halfway", 176), ("igglanova-arrived", 192)] {
        let r = row(label)?;
        let state = &r["state"];
        require(
            number(&state["map"]) == Some(0x24)
                && array(&state["temporary_objects"])?.iter().any(|o| {
                    number(&o["id"]) == Some(0x188)
                        && o["position"].as_array().is_some_and(|p| {
                            p.len() == 2 && number(&p[0]) == Some(480) && number(&p[1]) == Some(y)
                        })
                }),
            "missing Igglanova at recorded entrance position",
        )?;
        captures.push(json!({"label":label,"path":capture(r, label)?}));
    }
    let r = row("zema-restored")?;
    let restored = &r["state"];
    require(
        number(&restored["map"]) == Some(0x24)
            && array(&restored["flags"])?
                .iter()
                .any(|v| number(v) == Some(0x37)),
        "Zema aftermath not restored",
    )?;
    let active = indices(&restored["active_npcs"])?;
    let mut copies = Vec::new();
    for entry in array(&map["map_effects"])? {
        for path in array(&entry["paths"])? {
            if let Some(effects) = path.get("deferred_effects") {
                copies.extend(array(effects)?.iter().filter(|e| e["at"] == "0x051E56"));
            }
        }
    }
    require(
        copies.len() == 1,
        "pack must contain one US Zema palette copy at $051E56",
    )?;
    let copy = copies[0];
    let words: Vec<_> = array(&copy["words_hex"])?
        .iter()
        .map(|v| {
            v.as_str()
                .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
                .ok_or("invalid palette word".into())
        })
        .collect::<Result<_>>()?;
    let cram = array(&restored["cram"]["words"])?;
    require(
        words.len() == 16
            && cram.len() == 64
            && restored["cram"]["live"] == true
            && cram[48..]
                .iter()
                .map(number)
                .eq(words.iter().copied().map(Some)),
        "restored Zema CRAM line 3 differs from extracted palette copy",
    )?;
    let mut targets = BTreeMap::new();
    for target in array(&copy["affects"]["npc_sheets"])? {
        let index = number(&target["npc_index"]).ok_or("invalid replacement resident index")?;
        let sheet = target["to"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("invalid replacement sheet")?;
        require(
            targets.insert(index, sheet).is_none(),
            "duplicate replacement resident index",
        )?;
    }
    require(
        targets.keys().copied().collect::<BTreeSet<_>>() == active,
        "replacement mapping must cover all seven active residents",
    )?;
    let mut sheets = BTreeMap::new();
    for sheet in array(&restored["npc_sheets"])? {
        let index = number(&sheet["index"]).ok_or("invalid captured resident index")?;
        require(
            sheets.insert(index, sheet["sheet"].as_str()).is_none(),
            "duplicate captured resident index",
        )?;
    }
    require(
        sheets.keys().copied().collect::<BTreeSet<_>>() == active,
        "captured sheets must cover exactly the seven active residents",
    )?;
    for (index, target) in &targets {
        require(
            sheets.get(index) == Some(&Some(*target)),
            "resident has not taken its restored palette sheet",
        )?;
    }
    captures.push(json!({"label":"zema-restored","path":capture(r, "zema-restored")?}));
    Ok(
        json!({"pass":true,"pages":50,"resident_sheets":7,"palette_copy":"0x051E56","cram_line":3,"frames":frames,"captures":captures}),
    )
}

pub fn exchange(request: &Value) -> Result<Value> {
    match request["operation"].as_str() {
        Some("requests") => requests(&request["manifest"], request["tape_sha256"].as_str()),
        Some("receipt") => {
            receipt(
                &request["requests"],
                &request["report"],
                Path::new(request["directory"].as_str().ok_or("missing directory")?),
            )?;
            Ok(json!({"pass":true}))
        }
        Some("zema") => zema(&request["native"], &request["map"]),
        Some(operation) => {
            if let Some(rest) = operation.strip_prefix("ending-staff") {
                ending_staff::STAFF.exchange(rest, request)
            } else if let Some(rest) = operation.strip_prefix("ending-credits") {
                ending_credits::CREDITS.exchange(rest, request)
            } else if let Some(rest) = operation.strip_prefix("rss") {
                native_rss::exchange(rest, request)
            } else {
                Err("unknown native verification operation".into())
            }
        }
        None => Err("unknown native verification operation".into()),
    }
}

#[cfg(test)]
mod tests;
