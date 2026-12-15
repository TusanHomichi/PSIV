//! Native observation contracts, standalone presentation verifiers (BioPlant
//! alarm, BioPlant ORDER, Zema), recorded state validation, file identity,
//! memory verdict calculations, run-root snapshots, Godot resolution, and
//! certified presentation plans.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::path::Path;

pub use kit_oracle::sha256;
use serde_json::{Value, json};

pub mod alarm;
pub mod certification;
mod driver;
pub mod ending;
#[cfg(test)]
mod ending_compose;
pub mod ending_credits;
pub mod ending_staff;
pub mod flash_attack;
pub mod godot;
pub mod identity;
pub mod memory_verdict;
pub mod native_rss;
pub mod order;
mod output;
pub mod route;
pub mod run_root;
pub mod tape;
pub mod zema;

/// Run a serial Git or lock query before starting any capture workers. The
/// Linux CLI owns its descendants and must reap those holding the query's
/// pipes before waiting for EOF. Embedded library callers keep their own
/// signal and child handling.
fn preflight_output(command: &mut std::process::Command) -> std::io::Result<std::process::Output> {
    #[cfg(target_os = "linux")]
    if psiv_gate::supervise::is_installed() {
        return psiv_gate::supervise::run_cancellable(command)?.ok_or_else(|| {
            std::io::Error::other(format!(
                "cannot start {}",
                Path::new(command.get_program()).display()
            ))
        });
    }
    #[cfg(all(unix, any(test, not(target_os = "linux"))))]
    if certification::portable::installed() {
        return certification::portable::query(command);
    }
    command.stdin(std::process::Stdio::null()).output()
}

/// What the staff and credits endings share: pinned oracle frames, ordered
/// observations, exact comparisons and the verdict that records them. Each
/// ending module holds only its pairs, inputs and per-phase state checks.
pub(crate) mod ending_shared {
    use std::path::Path;

    use serde_json::{Value, json};

    use crate::certification::types::{Recipe, Region};
    use crate::{Result, array, number, require, sha256};

    /// The two tape-38 RAM patches shared by Ending staff and Ending credits.
    pub const ENDING_PATCHES: &[&str] = &["7200:FFFFECA8:8021", "7200:FFFFEC20:000C"];

    /// One oracle frame an ending compares a native capture against.
    pub trait Frame {
        fn label(&self) -> &str;
        fn frame(&self) -> u64;
        fn digest(&self) -> &str;
    }

    /// An ending's comparison contract.
    pub struct Ending<'a, P> {
        /// How messages name it: `staff`, `credits`.
        pub kind: &'a str,
        /// How many pairs it has, in words, as messages give it.
        pub count: &'a str,
        /// Environment variable naming the output directory for the native driver.
        pub output_env: &'a str,
        /// Tick Godot quits at, past the scene's last observation.
        pub quit_after: u64,
        /// Repository-relative path to the SceneTree driver under `tools/native/`.
        pub driver: &'a str,
        pub tape: &'a str,
        pub patches: &'a [&'a str],
        pub region: [u64; 4],
        pub pairs: &'a [P],
        /// The native capture the negative control compares against the
        /// oracle frame of another phase.
        pub control_label: &'a str,
        pub control_frame: u64,
        /// The control's name in its error, and the verdict key its report
        /// is recorded under.
        pub control: &'a str,
        pub control_key: &'a str,
        /// Files under the source root whose SHA-256 the verdict records.
        pub inputs: &'a [&'a str],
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

    impl<P: Frame> Ending<'_, P> {
        pub fn plan(&self) -> Value {
            json!({
                "tape": self.tape,
                "patches": self.patches,
                "pairs": self.pairs.iter().map(|p| json!({"label":p.label(),"frame":p.frame()})).collect::<Vec<_>>(),
                "region": self.region,
                "negative_control": {"native_label":self.control_label,"oracle_frame":self.control_frame}
            })
        }

        /// Convert this ending's `[x, y, width, height]` array into a validated
        /// [`Region`].
        pub fn compare_region(&self) -> Result<Region> {
            let [x, y, width, height] = self.region;
            let region = Region::new(
                u32::try_from(x).map_err(|_| "ending region x out of range")?,
                u32::try_from(y).map_err(|_| "ending region y out of range")?,
                u32::try_from(width).map_err(|_| "ending region width out of range")?,
                u32::try_from(height).map_err(|_| "ending region height out of range")?,
            );
            region.validate()?;
            Ok(region)
        }

        /// Ordered oracle frame numbers regenerated for this ending.
        #[must_use]
        pub fn oracle_frames(&self) -> Vec<u64> {
            self.pairs.iter().map(Frame::frame).collect()
        }

        /// Pinned SHA-256 digest for `self.control_frame`, looked up from `self.pairs`.
        pub fn control_oracle_digest(&self) -> Result<&str> {
            self.pairs
                .iter()
                .find(|pair| pair.frame() == self.control_frame)
                .map(Frame::digest)
                .ok_or_else(|| {
                    format!(
                        "ending {} negative control frame {} is not in pairs",
                        self.kind, self.control_frame
                    )
                })
        }

        /// Build a certification [`Recipe`] for regenerating all frames in `frames`.
        pub fn recipe<'b>(&'b self, frames: &'b [u64]) -> Result<Recipe<'b>> {
            let region = self.compare_region()?;
            let recipe = Recipe {
                name: self.kind,
                tape: self.tape,
                patches: self.patches,
                frames,
                region: Some(region),
            };
            recipe.validate()?;
            Ok(recipe)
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

        /// Hash each declared input through the same file handle whose type
        /// was checked. Local worktrees may link their read-only inputs.
        pub(crate) fn input_identity(&self, root: &Path) -> Result<Value> {
            let mut inputs = serde_json::Map::new();
            for &name in self.inputs {
                let digest = crate::run_root::sha256_file(&root.join(name))
                    .map_err(|error| error.to_string())?;
                inputs.insert(name.into(), Value::String(digest));
            }
            Ok(Value::Object(inputs))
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
            let mut verdict = serde_json::Map::new();
            verdict.insert("pass".into(), json!(true));
            verdict.insert("git".into(), request["metadata"]["git"].clone());
            verdict.insert("inputs".into(), self.input_identity(root)?);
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

        pub(crate) fn ok_comparisons<P: Frame>(ending: &Ending<'_, P>) -> Value {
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
            ending: &Ending<'_, P>,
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
            ending: &Ending<'_, P>,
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

        pub(crate) fn assert_negative_control_contract<P: Frame>(ending: &Ending<'_, P>) {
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

pub(crate) type Result<T> = std::result::Result<T, String>;

pub(crate) fn array(v: &Value) -> Result<&Vec<Value>> {
    v.as_array().ok_or_else(|| "expected an array".into())
}

// Godot's JSON state serializes integer-valued Variant numbers as floats.
// Request/result frame addresses deliberately use strict JSON integers instead.
pub(crate) fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        let n = v.as_f64()?;
        (n >= 0.0 && n < u64::MAX as f64 && n.fract() == 0.0).then_some(n as u64)
    })
}

pub(crate) fn require(ok: bool, message: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(message.into()) }
}

/// True when `text` is exactly `expected_len` lowercase ASCII hex characters.
pub(crate) const fn is_lowercase_hex(text: &str, expected_len: usize) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != expected_len {
        return false;
    }
    let mut index = 0;
    while index < expected_len {
        if !matches!(bytes[index], b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
        index += 1;
    }
    true
}

/// Validate the manifest before paths or frame addresses reach Godot.
pub fn requests(input: &Value, tape_sha256: Option<&str>) -> Result<Value> {
    let entries = if let Some(obj) = input.as_object() {
        let hash = obj.get("tape_sha256").and_then(Value::as_str);
        require(
            obj.len() == 2
                && obj.contains_key("requests")
                && hash.is_some_and(|s| is_lowercase_hex(s, 64))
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

/// Validate the same bytes whose digest is recorded by the native driver.
/// Symlinks and partial or resized viewport images are not captured evidence.
fn viewport_png(path: &Path) -> Result<Vec<u8>> {
    let read = |error: std::io::Error| format!("{}: {error}", path.display());
    require(
        std::fs::symlink_metadata(path).map_err(read)?.is_file(),
        "not a regular capture file",
    )?;
    let bytes = std::fs::read(path).map_err(read)?;
    // Validate the declared size before allocating the decoded pixel buffer.
    // The full decode must still reject short streams and invalid palette indices.
    let header = psiv_pack::png::parse_header(&bytes)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    require(
        (header.width, header.height) == (1280, 800),
        "expected a 1280x800 capture",
    )?;
    psiv_compare::read_rgb(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(bytes)
}

/// Godot serializes the playback state through JSON twice. A whole
/// floating-point value can therefore name a cell as well as an integer.
fn position(state: &Value) -> Option<(u16, [u16; 2])> {
    let coordinate = |n: &Value| u16::try_from(native_rss::json_int_or_whole_float(n)?).ok();
    let [x, y] = state["cell"].as_array()?.as_slice() else {
        return None;
    };
    Some((coordinate(&state["map"])?, [coordinate(x)?, coordinate(y)?]))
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
        require(
            position(&got["state"]).is_some(),
            "missing or invalid observation map/cell",
        )?;
        if want["capture"].as_bool() == Some(true) {
            let path = directory.join(format!("{}.png", want["label"].as_str().unwrap()));
            // A path JSON cannot spell can match no reported capture.
            let expected = path.to_str().ok_or("capture path is not UTF-8")?;
            require(
                got["capture"].as_str() == Some(expected),
                "capture path mismatch",
            )?;
            let bytes = viewport_png(&path)?;
            require(
                got["capture_file_sha256"].as_str() == Some(sha256(&bytes).as_str()),
                "capture file SHA-256 mismatch",
            )?;
        }
    }
    Ok(())
}

mod run_root_bridge {
    use std::path::Path;

    use serde_json::{Map, Value, json};

    use crate::Result;
    use crate::run_root::{
        BuildProfile, RunRootOptions, create_run_root, prepare, prepared, remove_run_root,
        snapshot_file, snapshot_tree,
    };

    fn require_object<'a>(request: &'a Value, allowed: &[&str]) -> Result<&'a Map<String, Value>> {
        let obj = request
            .as_object()
            .ok_or_else(|| "run-root request must be a JSON object".to_owned())?;
        for key in obj.keys() {
            if key != "operation" && !allowed.contains(&key.as_str()) {
                return Err(format!("unknown run-root field {key:?}"));
            }
        }
        Ok(obj)
    }

    fn req_path<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a Path> {
        obj.get(key)
            .and_then(Value::as_str)
            .map(Path::new)
            .ok_or_else(|| format!("missing string {key:?}"))
    }

    fn opt_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>> {
        match obj.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.as_str())),
            Some(_) => Err(format!("run-root field {key:?} must be string or null")),
        }
    }

    fn opt_bool(obj: &Map<String, Value>, key: &str, default: bool) -> Result<bool> {
        match obj.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::Bool(value)) => Ok(*value),
            Some(_) => Err(format!("run-root field {key:?} must be boolean")),
        }
    }

    fn opt_projects(obj: &Map<String, Value>) -> Result<usize> {
        match obj.get("projects") {
            None | Some(Value::Null) => Ok(1),
            Some(value) => {
                if let Some(count) = value.as_u64() {
                    usize::try_from(count)
                        .map_err(|_| format!("run-root field \"projects\" out of range: {count}"))
                } else if let Some(negative) = value.as_i64() {
                    Err(format!(
                        "a run root needs at least one project, not {negative}"
                    ))
                } else {
                    Err("run-root field \"projects\" must be an integer".to_owned())
                }
            }
        }
    }

    pub(crate) fn exchange(operation: &str, request: &Value) -> Result<Value> {
        match operation {
            "prepared" => {
                let obj = require_object(request, &["project"])?;
                let project = req_path(obj, "project")?;
                Ok(json!({ "prepared": prepared(project) }))
            }
            "prepare" => {
                let obj = require_object(request, &["project"])?;
                let project = req_path(obj, "project")?;
                let wrote = prepare(project)?;
                Ok(json!({ "wrote": wrote }))
            }
            "snapshot-file" => {
                let obj = require_object(request, &["source", "target"])?;
                let source = req_path(obj, "source")?;
                let target = req_path(obj, "target")?;
                let method = snapshot_file(source, target)?;
                Ok(json!({ "method": method.as_str() }))
            }
            "snapshot-tree" => {
                let obj = require_object(request, &["source", "target"])?;
                let source = req_path(obj, "source")?;
                let target = req_path(obj, "target")?;
                let method = snapshot_tree(source, target)?;
                Ok(json!({ "method": method.as_str() }))
            }
            "create" => {
                let obj = require_object(
                    request,
                    &["root", "source", "profile", "projects", "library", "pack"],
                )?;
                let root = req_path(obj, "root")?;
                let source = req_path(obj, "source")?;
                let profile = match opt_str(obj, "profile")? {
                    Some(text) => BuildProfile::parse(text)?,
                    None => BuildProfile::Debug,
                };
                let projects = opt_projects(obj)?;
                let mut options = RunRootOptions::new(source)
                    .with_profile(profile)
                    .with_projects(projects);
                if let Some(library) = opt_str(obj, "library")? {
                    options = options.with_library(library);
                }
                if let Some(pack) = opt_str(obj, "pack")? {
                    options = options.with_pack(pack);
                }
                let made = create_run_root(root, &options)?;
                made.record_json().map_err(String::from)
            }
            "remove" => {
                let obj = require_object(request, &["root", "keep_record"])?;
                let root = req_path(obj, "root")?;
                let keep_record = opt_bool(obj, "keep_record", false)?;
                remove_run_root(root, keep_record)?;
                Ok(json!({ "removed": true }))
            }
            _ => Err("unknown native verification operation".into()),
        }
    }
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
        Some(operation) => {
            if let Some(rest) = operation.strip_prefix("ending-staff") {
                ending_staff::STAFF.exchange(rest, request)
            } else if let Some(rest) = operation.strip_prefix("ending-credits") {
                ending_credits::CREDITS.exchange(rest, request)
            } else if let Some(rest) = operation.strip_prefix("rss") {
                native_rss::exchange(rest, request)
            } else if let Some(rest) = operation.strip_prefix("run-root-") {
                run_root_bridge::exchange(rest, request)
            } else if let Some(rest) = operation.strip_prefix("certification") {
                certification::exchange(rest, request)
            } else {
                Err("unknown native verification operation".into())
            }
        }
        None => Err("unknown native verification operation".into()),
    }
}

#[cfg(test)]
mod tests;
