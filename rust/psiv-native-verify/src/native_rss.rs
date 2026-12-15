//! Native replay memory verdict (`#92`, `#155`, `#887`): measurement, floor,
//! drift, coverage, and bracket calculations over resident-memory samples.
//!
//! Counter capability, normalization charges, and release/debug acceptance
//! policy remain owned solely by [`crate::memory_verdict`].

mod bracket;

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

pub use bracket::bracket_verdict;
pub(crate) use bracket::validate_measurements;

use crate::memory_verdict::{
    self, GodotStaticInput, MapStaticInput, StaticDriftInput, VerdictInput,
};

/// The floor window, in frames of field time observed on one map.
pub const FLOOR_FRAMES: i64 = 10_000;
/// Longest uncovered stretch reported against one floor window.
pub const GAP_LIMIT_FRAMES: i64 = FLOOR_FRAMES;
/// Minimum samples inside a floor window to distinguish a transient from a step.
pub const MIN_FLOOR_SAMPLES: i64 = 2;

/// Consecutive field frames a bracket probe waits before sampling.
pub const PROBE_SETTLE_FRAMES: i64 = 2_500;
/// Samples each bracket probe collects after settling.
pub const PROBE_SAMPLES: usize = 8;
/// Frames between consecutive bracket probe samples.
pub const PROBE_SAMPLE_EVERY: i64 = 250;
/// Maximum frames a bracket probe may wait to settle and finish sampling.
pub const PROBE_TIMEOUT_FRAMES: i64 = 20_000;
/// Zero-based CONTINUE slot used for the bracket probe save.
pub const PROBE_SLOT: i64 = 0;
/// File name holding the run's live slot while slot 1 is restored for the end probe.
pub const RUN_SLOT_FILE: &str = "slot_1.run.sram";

pub const FIELD: &str = "field";

/// Whole-route static/Rust-growth bound in MiB (`#155`).
pub const ROUTE_BOUND_MB: f64 = 8.0;
/// Default Godot object-count bound outside the named caches (`#155`).
pub const DEFAULT_OBJECT_BOUND: i64 = 64;

const CACHE_KEYS: [&str; 6] = [
    "entries",
    "textures",
    "nodes",
    "other_objects",
    "bytes",
    "ceiling",
];

type Result<T> = std::result::Result<T, String>;

/// Typed request for the `rss-verdict` native verifier operation.
#[derive(Debug, Clone)]
pub struct RssVerdictRequest {
    pub samples: Value,
    pub warmup_frames: i64,
    pub bound_mb: f64,
    pub object_bound: i64,
    pub floor_frames: i64,
    pub gap_limit_frames: i64,
    pub probes: Value,
}

impl RssVerdictRequest {
    pub fn from_request(request: &Value) -> Result<Self> {
        let obj = request
            .as_object()
            .ok_or_else(|| "rss-verdict request must be an object".to_owned())?;
        for key in obj.keys() {
            if !matches!(
                key.as_str(),
                "operation"
                    | "samples"
                    | "warmup_frames"
                    | "bound_mb"
                    | "object_bound"
                    | "floor_frames"
                    | "gap_limit_frames"
                    | "probes"
            ) {
                return Err(format!("unknown rss-verdict field: {key}"));
            }
        }
        let warmup_frames = obj
            .get("warmup_frames")
            .and_then(json_int)
            .ok_or_else(|| "rss-verdict requires integer warmup_frames".to_owned())?;
        let bound_mb = obj
            .get("bound_mb")
            .and_then(json_finite_f64)
            .ok_or_else(|| "rss-verdict requires finite numeric bound_mb".to_owned())?;
        let object_bound = optional_int(obj, "object_bound", DEFAULT_OBJECT_BOUND, "rss-verdict")?;
        let floor_frames = optional_int(obj, "floor_frames", FLOOR_FRAMES, "rss-verdict")?;
        let gap_limit_frames =
            optional_int(obj, "gap_limit_frames", GAP_LIMIT_FRAMES, "rss-verdict")?;
        Ok(Self {
            samples: obj.get("samples").cloned().unwrap_or(Value::Null),
            warmup_frames,
            bound_mb,
            object_bound,
            floor_frames,
            gap_limit_frames,
            probes: obj.get("probes").cloned().unwrap_or(Value::Null),
        })
    }
}

/// Typed request for the `rss-cadence` native verifier operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RssCadenceRequest {
    pub cadence: i64,
    pub floor_frames: i64,
}

impl RssCadenceRequest {
    pub fn from_request(request: &Value) -> Result<Self> {
        let obj = request
            .as_object()
            .ok_or_else(|| "rss-cadence request must be an object".to_owned())?;
        for key in obj.keys() {
            if !matches!(key.as_str(), "operation" | "cadence" | "floor_frames") {
                return Err(format!("unknown rss-cadence field: {key}"));
            }
        }
        let cadence = obj
            .get("cadence")
            .and_then(json_int)
            .ok_or_else(|| "rss-cadence requires integer cadence".to_owned())?;
        let floor_frames = optional_int(obj, "floor_frames", FLOOR_FRAMES, "rss-cadence")?;
        Ok(Self {
            cadence,
            floor_frames,
        })
    }
}

/// Typed request for the `rss-bracket` native verifier operation.
#[derive(Debug, Clone)]
pub struct RssBracketRequest {
    pub probes: Value,
    pub bound_mb: f64,
    pub object_bound: i64,
}

impl RssBracketRequest {
    pub fn from_request(request: &Value) -> Result<Self> {
        let obj = request
            .as_object()
            .ok_or_else(|| "rss-bracket request must be an object".to_owned())?;
        for key in obj.keys() {
            if !matches!(
                key.as_str(),
                "operation" | "probes" | "bound_mb" | "object_bound"
            ) {
                return Err(format!("unknown rss-bracket field: {key}"));
            }
        }
        let bound_mb = obj
            .get("bound_mb")
            .and_then(json_finite_f64)
            .ok_or_else(|| "rss-bracket requires finite numeric bound_mb".to_owned())?;
        let object_bound = optional_int(obj, "object_bound", DEFAULT_OBJECT_BOUND, "rss-bracket")?;
        Ok(Self {
            probes: obj.get("probes").cloned().unwrap_or(Value::Null),
            bound_mb,
            object_bound,
        })
    }
}

/// All RSS verdict constants owned by Rust.
pub fn config() -> Value {
    json!({
        "floor_frames": FLOOR_FRAMES,
        "gap_limit_frames": GAP_LIMIT_FRAMES,
        "min_floor_samples": MIN_FLOOR_SAMPLES,
        "probe_settle_frames": PROBE_SETTLE_FRAMES,
        "probe_samples": PROBE_SAMPLES,
        "probe_sample_every": PROBE_SAMPLE_EVERY,
        "probe_timeout_frames": PROBE_TIMEOUT_FRAMES,
        "probe_slot": PROBE_SLOT,
        "run_slot_file": RUN_SLOT_FILE,
        "route_bound_mb": ROUTE_BOUND_MB,
        "default_object_bound": DEFAULT_OBJECT_BOUND,
    })
}

/// Dispatch the `rss-*` operations exposed through `psiv_native_verify::exchange`.
pub fn exchange(operation: &str, request: &Value) -> Result<Value> {
    match operation {
        "-verdict" => {
            let typed = RssVerdictRequest::from_request(request)?;
            Ok(rss_verdict(
                &typed.samples,
                typed.warmup_frames,
                typed.bound_mb,
                typed.object_bound,
                typed.floor_frames,
                typed.gap_limit_frames,
                &typed.probes,
            ))
        }
        "-cadence" => {
            let typed = RssCadenceRequest::from_request(request)?;
            Ok(json!({"error": cadence_error(typed.cadence, typed.floor_frames)}))
        }
        "-bracket" => {
            let typed = RssBracketRequest::from_request(request)?;
            Ok(bracket_verdict(
                &typed.probes,
                typed.bound_mb,
                typed.object_bound,
            ))
        }
        "-config" => {
            let obj = request
                .as_object()
                .ok_or_else(|| "rss-config request must be an object".to_owned())?;
            for key in obj.keys() {
                if key != "operation" {
                    return Err(format!("unknown rss-config field: {key}"));
                }
            }
            Ok(config())
        }
        _ => Err("unknown native verification operation".into()),
    }
}

/// Strict JSON integer (rejects booleans and floats, matching Python's `_is_int`).
pub(super) fn json_int(value: &Value) -> Option<i64> {
    value.as_i64()
}

pub(super) fn json_finite_f64(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite())
}

fn optional_int(obj: &Map<String, Value>, key: &str, default: i64, op: &str) -> Result<i64> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => json_int(value).ok_or_else(|| format!("{op} {key} must be an integer")),
    }
}

/// Godot's JSON reads every number back as a float; accept whole-number floats
/// and integers while strictly rejecting booleans and fractional floats.
pub(super) fn json_int_or_whole_float(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    let f = value.as_f64()?;
    if f.is_finite() && f.fract() == 0.0 && f >= (i64::MIN as f64) && f < (i64::MAX as f64) {
        Some(f as i64)
    } else {
        None
    }
}

/// Round to `digits` decimal places with IEEE 754 round-half-to-even on the
/// exact decimal value of `value`, matching Python's built-in `round(x, ndigits)`.
fn round_digits(value: f64, digits: usize) -> f64 {
    if !value.is_finite() {
        return value;
    }
    format!("{value:.digits$}").parse::<f64>().unwrap_or(value)
}

pub(super) fn mb(kb: f64) -> f64 {
    round_digits(kb / 1024.0, 1)
}

/// Field samples per floor window at `cadence` frames between samples.
pub fn floor_samples_for(cadence: i64, floor_frames: i64) -> i64 {
    debug_assert!(cadence > 0);
    let num = i128::from(floor_frames) + i128::from(cadence) - 1;
    let den = i128::from(cadence);
    num.div_euclid(den) as i64
}

/// Why `cadence` cannot be judged, or `None`. A floor needs at least
/// `MIN_FLOOR_SAMPLES` samples inside `floor_frames`.
pub fn cadence_error(cadence: i64, floor_frames: i64) -> Option<String> {
    if cadence < 1 {
        return Some(format!(
            "sample cadence {cadence} frames: samples must advance at least one frame"
        ));
    }
    if i128::from(cadence) * i128::from(MIN_FLOOR_SAMPLES) > i128::from(floor_frames) {
        let max_cadence = floor_frames.div_euclid(MIN_FLOOR_SAMPLES);
        return Some(format!(
            "sample cadence {cadence} frames is coarser than {max_cadence} \
             (a {floor_frames}-frame floor needs {MIN_FLOOR_SAMPLES} samples)"
        ));
    }
    None
}

/// Least-squares slope of `values` against `frames` in KiB per 1,000 gameplay
/// frames.
pub fn rss_slope(points: &[(i64, f64)]) -> Option<f64> {
    if points.len() < 2 {
        return None;
    }
    let count = points.len() as f64;
    let frames: Vec<f64> = points
        .iter()
        .map(|&(frame, _)| frame as f64 / 1000.0)
        .collect();
    let mean_f = frames.iter().sum::<f64>() / count;
    let mean_v = points.iter().map(|&(_, v)| v).sum::<f64>() / count;
    let spread: f64 = frames
        .iter()
        .map(|&f| {
            let df = f - mean_f;
            df * df
        })
        .sum();
    if spread == 0.0 {
        return None;
    }
    let covariance: f64 = frames
        .iter()
        .zip(points)
        .map(|(&f, &(_, v))| (f - mean_f) * (v - mean_v))
        .sum();
    Some(round_digits(covariance / spread, 1))
}

#[derive(Debug, Clone)]
struct MapFloorSeries<T> {
    first_field_frame: i64,
    /// `(window_start_frame, low_sample_frame, low_value)`.
    series: Vec<(i64, i64, T)>,
}

fn map_floors<T: Copy + PartialOrd>(
    field: &[(i64, i64, T)],
    window: usize,
) -> (BTreeMap<i64, MapFloorSeries<T>>, BTreeMap<i64, usize>) {
    let mut by_map: BTreeMap<i64, Vec<(i64, T)>> = BTreeMap::new();
    for &(map_id, frame, value) in field {
        by_map.entry(map_id).or_default().push((frame, value));
    }
    let mut floors = BTreeMap::new();
    let mut short = BTreeMap::new();
    for (map_id, samples) in by_map {
        if samples.len() < window {
            short.insert(map_id, samples.len());
            continue;
        }
        let mut series = Vec::with_capacity(samples.len() - window + 1);
        for span in samples.windows(window) {
            let (mut low_frame, mut low_value) = span[0];
            for &(frame, value) in &span[1..] {
                if value < low_value {
                    low_frame = frame;
                    low_value = value;
                }
            }
            series.push((span[0].0, low_frame, low_value));
        }
        floors.insert(
            map_id,
            MapFloorSeries {
                first_field_frame: samples[0].0,
                series,
            },
        );
    }
    (floors, short)
}

fn pooled_drift<T: Copy>(
    floors: &BTreeMap<i64, MapFloorSeries<T>>,
    to_f64: impl Fn(T) -> f64,
) -> (Option<f64>, Option<i64>, usize) {
    let mut numerator = 0.0_f64;
    let mut denominator = 0.0_f64;
    let mut min_frame: Option<i64> = None;
    let mut max_frame: Option<i64> = None;
    let mut count = 0_usize;
    for entry in floors.values() {
        let len = entry.series.len();
        if len == 0 {
            continue;
        }
        count += len;
        let len_f = len as f64;
        let mut sum_x = 0.0_f64;
        let mut sum_y = 0.0_f64;
        for &(_, frame, value) in &entry.series {
            min_frame = Some(min_frame.map_or(frame, |cur| cur.min(frame)));
            max_frame = Some(max_frame.map_or(frame, |cur| cur.max(frame)));
            sum_x += frame as f64;
            sum_y += to_f64(value);
        }
        let mean_x = sum_x / len_f;
        let mean_y = sum_y / len_f;
        for &(_, frame, value) in &entry.series {
            let dx = frame as f64 - mean_x;
            numerator += dx * (to_f64(value) - mean_y);
            denominator += dx * dx;
        }
    }
    let rate = (denominator != 0.0).then_some(numerator / denominator);
    let span = min_frame.zip(max_frame).map(|(lo, hi)| hi - lo);
    (rate, span, count)
}

fn coverage_gaps(
    floors: &BTreeMap<i64, MapFloorSeries<f64>>,
    start: i64,
    end: i64,
) -> Vec<(i64, i64)> {
    let mut spans: Vec<(i64, i64)> = floors
        .values()
        .filter(|entry| entry.series.len() >= 2)
        .map(|entry| (entry.first_field_frame, entry.series.last().unwrap().0))
        .collect();
    spans.sort_unstable();
    let mut gaps = Vec::new();
    let mut cursor = start;
    for (low, high) in spans {
        if low > cursor {
            gaps.push((cursor, low));
        }
        cursor = cursor.max(high);
    }
    if end > cursor {
        gaps.push((cursor, end));
    }
    gaps
}

struct MapGrowth {
    field_samples: usize,
    floors: usize,
    first_field_frame: i64,
    last_floor_start: i64,
    first_floor_static_mb: f64,
    static_growth_mb: f64,
    static_peak_floor_frame: i64,
    object_growth: i64,
    object_peak_floor_frame: i64,
}

fn growth(
    floors: &BTreeMap<i64, MapFloorSeries<f64>>,
    objects: &BTreeMap<i64, MapFloorSeries<i64>>,
    window: usize,
) -> Vec<(i64, MapGrowth)> {
    let mut out = Vec::with_capacity(floors.len());
    for (&map_id, static_entry) in floors {
        let series = &static_entry.series;
        let object_series = &objects[&map_id].series;
        let mut top_static = series[0];
        for &floor in &series[1..] {
            if floor.2 > top_static.2 {
                top_static = floor;
            }
        }
        let mut top_objects = object_series[0];
        for &floor in &object_series[1..] {
            if floor.2 > top_objects.2 {
                top_objects = floor;
            }
        }
        out.push((
            map_id,
            MapGrowth {
                field_samples: series.len() + window - 1,
                floors: series.len(),
                first_field_frame: static_entry.first_field_frame,
                last_floor_start: series.last().unwrap().0,
                first_floor_static_mb: mb(series[0].2),
                static_growth_mb: mb(top_static.2 - series[0].2),
                static_peak_floor_frame: top_static.1,
                object_growth: top_objects.2 - object_series[0].2,
                object_peak_floor_frame: top_objects.1,
            },
        ));
    }
    out
}

struct ParsedRssSample {
    frame: i64,
    elapsed_ms: i64,
    rss_kb: i64,
    static_kb: i64,
    objects: i64,
    map: i64,
    rust_live_bytes: i64,
    activity: String,
    static_cache_kb: f64,
    has_cache_field: bool,
    cache_objects: Option<Value>,
    cache_bytes: Option<Value>,
    cache_per_texture: Option<Value>,
}

fn parse_rss_sample(item: &Value) -> Option<ParsedRssSample> {
    let obj = item.as_object()?;
    let activity = obj.get("activity")?.as_str()?.to_owned();
    Some(ParsedRssSample {
        frame: json_int(obj.get("frame")?)?,
        elapsed_ms: json_int(obj.get("elapsed_ms")?)?,
        rss_kb: json_int(obj.get("rss_kb")?)?,
        static_kb: json_int(obj.get("static_kb")?)?,
        objects: json_int(obj.get("objects")?)?,
        map: json_int(obj.get("map")?)?,
        rust_live_bytes: json_int(obj.get("rust_live_bytes")?)?,
        activity,
        static_cache_kb: 0.0,
        has_cache_field: obj.contains_key("cache_objects") || obj.contains_key("cache_bytes"),
        cache_objects: obj.get("cache_objects").cloned(),
        cache_bytes: obj.get("cache_bytes").cloned(),
        cache_per_texture: obj.get("cache_per_texture").cloned(),
    })
}

fn parse_all_readable(raw_samples: &[Value]) -> Option<Vec<ParsedRssSample>> {
    let mut parsed = Vec::with_capacity(raw_samples.len());
    for item in raw_samples {
        parsed.push(parse_rss_sample(item)?);
    }
    if !parsed.windows(2).all(|pair| pair[1].frame > pair[0].frame) {
        return None;
    }
    Some(parsed)
}

fn fail_verdict(mut verdict: Map<String, Value>, reason: impl Into<Value>) -> Value {
    verdict.insert("pass".into(), json!(false));
    verdict.insert("reason".into(), reason.into());
    Value::Object(verdict)
}

struct FieldSeries {
    named: bool,
    static_kb: Vec<(i64, i64, f64)>,
    objects: Vec<(i64, i64, i64)>,
}

fn extract_field_series(
    field: &[&ParsedRssSample],
    prepared_probes: &Value,
) -> Result<FieldSeries> {
    let present_count = field.iter().filter(|s| s.has_cache_field).count();
    if present_count > 0 && present_count != field.len() {
        return Err("some field samples lack the named cache counts".into());
    }
    let named = !field.is_empty() && present_count == field.len();
    let mut field_static = Vec::with_capacity(field.len());
    let mut field_objects = Vec::with_capacity(field.len());
    if !named {
        for &sample in field {
            field_static.push((sample.map, sample.frame, sample.static_kb as f64));
            field_objects.push((sample.map, sample.frame, sample.objects));
        }
        return Ok(FieldSeries {
            named: false,
            static_kb: field_static,
            objects: field_objects,
        });
    }
    for &sample in field {
        let Some(cache_objects) = sample.cache_objects.as_ref().and_then(json_int) else {
            return Err("a named cache count is not an integer".into());
        };
        if sample.cache_bytes.as_ref().and_then(json_int).is_none() {
            return Err("a named cache count is not an integer".into());
        }
        let objects_unnamed = i128::from(sample.objects) - i128::from(cache_objects);
        let static_unnamed_kb = sample.static_kb as f64 - sample.static_cache_kb;
        if objects_unnamed < 0 || static_unnamed_kb < 0.0 {
            return Err("a sample's named caches exceed its objects or static memory".into());
        }
        let objects_unnamed = i64::try_from(objects_unnamed).map_err(|_| {
            "a sample's named caches exceed its objects or static memory".to_owned()
        })?;
        field_static.push((sample.map, sample.frame, static_unnamed_kb));
        field_objects.push((sample.map, sample.frame, objects_unnamed));
    }
    let probe_obj = prepared_probes.as_object();
    let start_basis = probe_obj
        .and_then(|p| p.get("start"))
        .and_then(Value::as_object)
        .and_then(|s| s.get("objects_per_texture"))
        .and_then(json_int);
    let end_basis = probe_obj
        .and_then(|p| p.get("end"))
        .and_then(Value::as_object)
        .and_then(|e| e.get("objects_per_texture"))
        .and_then(json_int);
    if let (Some(sb), Some(eb)) = (start_basis, end_basis)
        && sb != eb
    {
        return Err(format!("the probes' cache bases differ ({sb} vs {eb})"));
    }
    if let Some(probe_basis) = start_basis.or(end_basis) {
        let mismatch = field.iter().any(|sample| {
            sample.cache_per_texture.as_ref().and_then(json_int) != Some(probe_basis)
        });
        if mismatch {
            let basis = field
                .iter()
                .map(|sample| match &sample.cache_per_texture {
                    None | Some(Value::Null) => "None".to_owned(),
                    Some(v) => v.to_string(),
                })
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "a sample's cache basis differs from the probe's {probe_basis}: [{basis}]"
            ));
        }
    }
    Ok(FieldSeries {
        named: true,
        static_kb: field_static,
        objects: field_objects,
    })
}

/// Memory after warm-up stays bounded (`#92`).
///
/// Counter preparation and final acceptance are delegated to
/// [`memory_verdict::prepare`] and [`memory_verdict::finalize_verdict`].
pub fn rss_verdict(
    samples: &Value,
    warmup_frames: i64,
    bound_mb: f64,
    object_bound: i64,
    floor_frames: i64,
    gap_limit_frames: i64,
    probes: &Value,
) -> Value {
    let empty: Vec<Value> = Vec::new();
    let raw_samples = samples.as_array().unwrap_or(&empty);
    let mut verdict = Map::new();
    verdict.insert("warmup_frames".into(), json!(warmup_frames));
    verdict.insert("bound_mb".into(), json!(bound_mb));
    verdict.insert("object_bound".into(), json!(object_bound));
    verdict.insert("floor_frames".into(), json!(floor_frames));
    verdict.insert("gap_limit_frames".into(), json!(gap_limit_frames));
    verdict.insert("samples".into(), json!(raw_samples.len()));

    let initial_parsed = parse_all_readable(raw_samples);
    let (warmup_count, measured_count, any_nonpositive_rss) = match &initial_parsed {
        Some(parsed) => (
            parsed.iter().filter(|s| s.frame < warmup_frames).count(),
            parsed.iter().filter(|s| s.frame >= warmup_frames).count(),
            parsed.iter().any(|s| s.rss_kb <= 0),
        ),
        None => (0, 0, false),
    };
    verdict.insert("samples_after_warmup".into(), json!(measured_count));
    if measured_count < 2 || warmup_count == 0 || initial_parsed.is_none() || any_nonpositive_rss {
        return fail_verdict(verdict, "missing or unreadable samples around warm-up");
    }

    let prepared = match memory_verdict::prepare(&bracket::prepare_input(Some(raw_samples), probes))
    {
        Ok(prepared) => prepared,
        Err(error) => {
            verdict.insert("pass".into(), json!(false));
            verdict.insert("reason".into(), json!(error.message));
            if let Some(diagnostic) = error.bracket_diagnostic() {
                verdict.insert(
                    "bracket".into(),
                    json!({"pass": false, "reason": diagnostic.reason}),
                );
            }
            return Value::Object(verdict);
        }
    };
    let mut prepared_samples = initial_parsed.expect("checked above");
    for (sample, charge) in prepared_samples.iter_mut().zip(
        prepared
            .sample_static_cache_kb
            .expect("samples were provided"),
    ) {
        sample.static_cache_kb = charge;
    }

    let cadence = prepared_samples
        .windows(2)
        .map(|pair| pair[1].frame - pair[0].frame)
        .min()
        .expect("at least 3 samples");
    verdict.insert("cadence_frames".into(), json!(cadence));
    if let Some(refused) = cadence_error(cadence, floor_frames) {
        return fail_verdict(verdict, refused);
    }

    let window = floor_samples_for(cadence, floor_frames) as usize;
    let measured: Vec<&ParsedRssSample> = prepared_samples
        .iter()
        .filter(|s| s.frame >= warmup_frames)
        .collect();
    let baseline = measured[0];
    let last = *measured.last().expect("at least 2 measured samples");
    let span_s = (last.elapsed_ms - baseline.elapsed_ms) as f64 / 1000.0;

    let rust_kb_of = |s: &ParsedRssSample| s.rust_live_bytes as f64 / 1024.0;
    let residual_kb_of = |s: &ParsedRssSample| s.rss_kb as f64 - s.static_kb as f64 - rust_kb_of(s);

    let mut peak_rust = baseline;
    let mut peak_rust_kb = rust_kb_of(baseline);
    for &sample in &measured[1..] {
        let kb = rust_kb_of(sample);
        if kb > peak_rust_kb {
            peak_rust = sample;
            peak_rust_kb = kb;
        }
    }
    let baseline_rust_kb = rust_kb_of(baseline);
    let rust_growth = peak_rust_kb - baseline_rust_kb;

    let field: Vec<&ParsedRssSample> = measured
        .iter()
        .copied()
        .filter(|s| s.activity == FIELD)
        .collect();
    let FieldSeries {
        named,
        static_kb: field_static,
        objects: field_objects,
    } = match extract_field_series(&field, probes) {
        Ok(parts) => parts,
        Err(reason) => return fail_verdict(verdict, reason),
    };

    let (floors, short) = map_floors(&field_static, window);
    let (object_floors, _) = map_floors(&field_objects, window);
    let map_growths = growth(&floors, &object_floors, window);

    let mut unjudged = Map::new();
    for (map_id, count) in short {
        unjudged.insert(
            map_id.to_string(),
            json!(format!(
                "{count} field sample(s) past warm-up, fewer than {window}"
            )),
        );
    }

    let (static_rate, static_span, static_pooled) = pooled_drift(&floors, |v| v);
    let (object_rate, object_span, object_pooled) = pooled_drift(&object_floors, |v| v as f64);
    let gaps = coverage_gaps(&floors, baseline.frame, last.frame);
    let widest = gaps
        .iter()
        .copied()
        .fold(None::<(i64, i64)>, |best, gap| match best {
            Some(cur) if (gap.1 - gap.0) <= (cur.1 - cur.0) => Some(cur),
            _ => Some(gap),
        });

    let mut worst_static: Option<(String, f64, i64)> = None;
    for (map_id, entry) in &map_growths {
        if worst_static
            .as_ref()
            .is_none_or(|(_, best, _)| entry.static_growth_mb > *best)
        {
            worst_static = Some((
                map_id.to_string(),
                entry.static_growth_mb,
                entry.static_peak_floor_frame,
            ));
        }
    }
    let mut worst_objects: Option<(String, i64, i64)> = None;
    for (map_id, entry) in &map_growths {
        if worst_objects
            .as_ref()
            .is_none_or(|(_, best, _)| entry.object_growth > *best)
        {
            worst_objects = Some((
                map_id.to_string(),
                entry.object_growth,
                entry.object_peak_floor_frame,
            ));
        }
    }

    let static_drift = static_rate
        .zip(static_span)
        .map(|(rate, span)| rate * span as f64);
    let object_drift = object_rate
        .zip(object_span)
        .map(|(rate, span)| rate * span as f64);

    let mut activities: BTreeMap<String, usize> = BTreeMap::new();
    for &sample in &measured {
        *activities.entry(sample.activity.clone()).or_insert(0) += 1;
    }

    let rss_points: Vec<(i64, f64)> = measured
        .iter()
        .map(|s| (s.frame, s.rss_kb as f64))
        .collect();
    let rust_points: Vec<(i64, f64)> = measured.iter().map(|s| (s.frame, rust_kb_of(s))).collect();
    let peak_rss_kb = measured.iter().map(|s| s.rss_kb).max().unwrap();
    let peak_residual_kb = measured
        .iter()
        .map(|s| residual_kb_of(s))
        .fold(f64::NEG_INFINITY, f64::max);
    let min_residual_kb = measured
        .iter()
        .map(|s| residual_kb_of(s))
        .fold(f64::INFINITY, f64::min);

    let (ws_map, ws_growth, ws_frame) = match worst_static {
        Some((m, g, f)) => (Some(m), Some(g), Some(f)),
        None => (None, None, None),
    };
    let (wo_map, wo_growth, wo_frame) = match worst_objects {
        Some((m, g, f)) => (Some(m), Some(g), Some(f)),
        None => (None, None, None),
    };

    let gaps_json: Vec<Value> = gaps
        .iter()
        .map(|&(low, high)| json!({"from": low, "to": high, "frames": high - low}))
        .collect();
    let uncovered_frames: i64 = gaps.iter().map(|&(low, high)| high - low).sum();
    let widest_gap_frames = widest.map_or(0, |(low, high)| high - low);

    let rust_heap_pass = rust_growth / 1024.0 <= bound_mb;
    let godot_static_pass = map_growths
        .iter()
        .all(|(_, entry)| entry.static_growth_mb <= bound_mb);
    let objects_pass = map_growths
        .iter()
        .all(|(_, entry)| entry.object_growth <= object_bound);
    let (bracket_decision, bracket_json) = bracket::bracket_verdict_prepared(
        probes,
        bound_mb,
        object_bound,
        prepared.capability,
        prepared.start_probe_static_cache_kb.as_deref(),
        prepared.end_probe_static_cache_kb.as_deref(),
    );

    verdict.insert("baseline_frame".into(), json!(baseline.frame));
    verdict.insert("last_frame".into(), json!(last.frame));
    verdict.insert("floor_samples".into(), json!(window));
    verdict.insert("span_s".into(), json!(round_digits(span_s, 1)));
    verdict.insert("activities".into(), json!(activities));
    verdict.insert(
        "rss_mb".into(),
        json!({
            "baseline": mb(baseline.rss_kb as f64),
            "last": mb(last.rss_kb as f64),
            "peak": mb(peak_rss_kb as f64),
            "slope_kb_per_kframe": rss_slope(&rss_points),
        }),
    );
    verdict.insert(
        "rust_heap".into(),
        json!({
            "baseline_mb": mb(baseline_rust_kb),
            "peak_mb": mb(peak_rust_kb),
            "peak_frame": peak_rust.frame,
            "last_mb": mb(rust_kb_of(last)),
            "growth_mb": mb(rust_growth),
            "slope_kb_per_kframe": rss_slope(&rust_points),
            "pass": rust_heap_pass,
        }),
    );
    verdict.insert(
        "residual".into(),
        json!({
            "baseline_mb": mb(residual_kb_of(baseline)),
            "peak_mb": mb(peak_residual_kb),
            "min_mb": mb(min_residual_kb),
            "last_mb": mb(residual_kb_of(last)),
        }),
    );
    verdict.insert("maps_unjudged".into(), Value::Object(unjudged));
    verdict.insert(
        "objects".into(),
        json!({
            "worst_map": wo_map,
            "growth": wo_growth,
            "floor_frame": wo_frame,
            "outside_caches": named,
            "pass": objects_pass,
        }),
    );
    verdict.insert(
        "object_drift".into(),
        json!({
            "floors_pooled": object_pooled,
            "outside_caches": named,
            "rate_per_kframe": object_rate.map(|r| round_digits(r * 1000.0, 3)),
            "drift": object_drift.map(|d| round_digits(d, 1)),
            "within_bound": object_drift.is_some_and(|d| d <= object_bound as f64),
        }),
    );
    verdict.insert(
        "coverage".into(),
        json!({
            "gaps": gaps_json,
            "widest_gap_frames": widest_gap_frames,
            "uncovered_frames": uncovered_frames,
            "within_limit": !map_growths.is_empty()
                && gaps.iter().all(|&(low, high)| high - low <= gap_limit_frames),
        }),
    );
    verdict.insert("bracket".into(), bracket_json);

    let finalized = match memory_verdict::finalize_verdict(
        prepared.capability,
        VerdictInput {
            rust_heap_pass: Some(rust_heap_pass),
            objects_pass: Some(objects_pass),
            bracket: Some(bracket_decision),
            godot_static: GodotStaticInput {
                pass: Some(godot_static_pass),
                growth_mb: ws_growth,
            },
            static_drift: StaticDriftInput {
                drift_mb: static_drift.map(mb),
                within_bound: static_drift.is_some_and(|d| d / 1024.0 <= bound_mb),
            },
            maps: map_growths
                .iter()
                .map(|(_, entry)| MapStaticInput {
                    first_floor_static_mb: entry.first_floor_static_mb,
                    static_growth_mb: entry.static_growth_mb,
                })
                .collect(),
        },
    ) {
        Ok(finalized) => finalized,
        Err(error) => return fail_verdict(verdict, error),
    };

    let mut maps_json = Map::new();
    for ((map_id, entry), map_finalized) in map_growths.iter().zip(&finalized.maps) {
        maps_json.insert(
            map_id.to_string(),
            json!({
                "field_samples": entry.field_samples,
                "floors": entry.floors,
                "first_field_frame": entry.first_field_frame,
                "last_floor_start": entry.last_floor_start,
                "first_floor_static_mb": map_finalized.first_floor_static_mb,
                "static_growth_mb": map_finalized.static_growth_mb,
                "static_peak_floor_frame": entry.static_peak_floor_frame,
                "object_growth": entry.object_growth,
                "object_peak_floor_frame": entry.object_peak_floor_frame,
            }),
        );
    }
    verdict.insert("maps".into(), Value::Object(maps_json));
    verdict.insert(
        "godot_static".into(),
        json!({
            "worst_map": ws_map,
            "growth_mb": finalized.godot_static.growth_mb,
            "floor_frame": ws_frame,
            "maps_judged": map_growths.len(),
            "outside_caches": named,
            "pass": finalized.godot_static.pass,
            "judged": finalized.godot_static.judged,
        }),
    );
    verdict.insert(
        "static_drift".into(),
        json!({
            "floors_pooled": static_pooled,
            "outside_caches": named,
            "rate_kb_per_kframe": static_rate.map(|r| round_digits(r * 1000.0, 2)),
            "drift_mb": finalized.static_drift.drift_mb,
            "within_bound": finalized.static_drift.within_bound,
        }),
    );
    verdict.insert("pass".into(), json!(finalized.pass));
    verdict.insert("static_available".into(), json!(finalized.static_available));
    Value::Object(verdict)
}
