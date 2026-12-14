use std::path::PathBuf;

use psiv_native_verify::native_rss::{
    DEFAULT_OBJECT_BOUND, FLOOR_FRAMES, GAP_LIMIT_FRAMES, PROBE_SAMPLES, PROBE_SETTLE_FRAMES,
    rss_verdict,
};
use serde_json::{Map, Value, json};

pub const EVERY: i64 = 2500;
pub const WARMUP: i64 = 5000;

pub fn chapter14_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/native_rss/chapter14.json")
}

#[derive(Clone)]
pub struct Row {
    pub rss: f64,
    pub static_mb: f64,
    pub objects: i64,
    pub map_id: i64,
    pub activity: &'static str,
}

pub fn row(rss: f64, static_mb: f64, objects: i64, map_id: i64) -> Row {
    Row {
        rss,
        static_mb,
        objects,
        map_id,
        activity: "field",
    }
}

pub fn row_act(rss: f64, static_mb: f64, objects: i64, map_id: i64, activity: &'static str) -> Row {
    Row {
        rss,
        static_mb,
        objects,
        map_id,
        activity,
    }
}

#[derive(Clone, Copy)]
pub struct PlanStep {
    pub map_id: i64,
    pub static_mb: f64,
    pub objects: i64,
    pub count: usize,
    pub activity: &'static str,
}

pub const fn step(map_id: i64, static_mb: f64, objects: i64, count: usize) -> PlanStep {
    PlanStep {
        map_id,
        static_mb,
        objects,
        count,
        activity: "field",
    }
}

pub const fn step_act(
    map_id: i64,
    static_mb: f64,
    objects: i64,
    count: usize,
    activity: &'static str,
) -> PlanStep {
    PlanStep {
        map_id,
        static_mb,
        objects,
        count,
        activity,
    }
}

pub const WARM: PlanStep = step(9, 100.0, 2800, 1);

pub fn swing() -> Vec<PlanStep> {
    let pair = [step(1, 210.0, 2800, 4), step(2, 100.0, 2800, 4)];
    let mut out = Vec::with_capacity(6);
    for _ in 0..3 {
        out.extend_from_slice(&pair);
    }
    out
}

pub fn samples_with(rows: &[Row], every: i64, residual: f64) -> Value {
    let out: Vec<Value> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let idx = (i + 1) as i64;
            json!({
                "frame": every * idx,
                "elapsed_ms": 1000 * idx,
                "rss_kb": (r.rss * 1024.0) as i64,
                "static_kb": (r.static_mb * 1024.0) as i64,
                "rust_live_bytes": ((r.rss - r.static_mb - residual) * 1024.0 * 1024.0) as i64,
                "objects": r.objects,
                "map": r.map_id,
                "activity": r.activity,
            })
        })
        .collect();
    Value::Array(out)
}

pub fn samples(rows: &[Row]) -> Value {
    samples_with(rows, EVERY, 0.0)
}

pub fn visits_with(
    plan: &[PlanStep],
    extension: f64,
    mut static_leak: impl FnMut(usize) -> f64,
    mut object_leak: impl FnMut(usize) -> i64,
) -> Vec<Row> {
    let mut rows = Vec::new();
    for p in plan {
        for _ in 0..p.count {
            let idx = rows.len();
            let extra = static_leak(idx);
            rows.push(Row {
                rss: p.static_mb + extra + extension,
                static_mb: p.static_mb + extra,
                objects: p.objects + object_leak(idx),
                map_id: p.map_id,
                activity: p.activity,
            });
        }
    }
    rows
}

pub fn visits(plan: &[PlanStep]) -> Vec<Row> {
    visits_with(plan, 150.0, |_| 0.0, |_| 0)
}

pub fn warm_swing() -> Vec<PlanStep> {
    let mut plan = vec![WARM];
    plan.extend(swing());
    plan
}

pub fn cache(
    entries: i64,
    textures: Option<i64>,
    nodes: i64,
    other: i64,
    mb: f64,
    ceiling: i64,
) -> Value {
    json!({
        "entries": entries as f64,
        "textures": textures.unwrap_or(entries) as f64,
        "nodes": nodes as f64,
        "other_objects": other as f64,
        "bytes": ((mb * 1024.0 * 1024.0) as i64) as f64,
        "ceiling": ceiling as f64,
    })
}

pub fn default_cache() -> Value {
    cache(0, None, 0, 0, 0.0, 100)
}

pub struct ProbeOpts {
    pub static_mb: f64,
    pub objects: i64,
    pub extension: f64,
    pub settled: bool,
    pub count: usize,
    pub caches: Option<Map<String, Value>>,
    pub orphans: i64,
    pub per_texture: i64,
    pub residual: f64,
    pub monitor: bool,
}

impl Default for ProbeOpts {
    fn default() -> Self {
        Self {
            static_mb: 100.0,
            objects: 2800,
            extension: 150.0,
            settled: true,
            count: PROBE_SAMPLES,
            caches: None,
            orphans: 0,
            per_texture: 2,
            residual: 0.0,
            monitor: true,
        }
    }
}

pub fn probe(opts: ProbeOpts) -> Value {
    let caches = opts.caches.unwrap_or_else(|| {
        let mut map = Map::new();
        map.insert("battle_command_tiles".into(), default_cache());
        map
    });
    let caches_val = Value::Object(caches);
    let samples: Vec<Value> = (0..opts.count)
        .map(|i| {
            json!({
                "frame": PROBE_SETTLE_FRAMES + 250 * (i as i64 + 1),
                "rss_kb": ((opts.static_mb + opts.extension + opts.residual) * 1024.0) as i64,
                "rust_live_bytes": (opts.extension * 1024.0 * 1024.0) as i64,
                "static_kb": (opts.static_mb * 1024.0) as i64,
                "objects": opts.objects,
                "orphan_nodes": opts.orphans,
                "nodes": 30,
                "caches": caches_val.clone(),
                "activity": "field",
                "map": 19,
            })
        })
        .collect();
    json!({
        "settled": opts.settled,
        "frames_waited": PROBE_SETTLE_FRAMES + 2000,
        "objects_per_texture": opts.per_texture,
        "orphan_monitor_alive": opts.monitor,
        "samples": samples,
    })
}

pub fn default_probe() -> Value {
    probe(ProbeOpts::default())
}

pub fn bracket_with(
    start_static: f64,
    end_static: f64,
    start_objects: i64,
    end_objects: i64,
    start_extension: f64,
    end_extension: f64,
) -> Value {
    json!({
        "start": probe(ProbeOpts {
            static_mb: start_static,
            objects: start_objects,
            extension: start_extension,
            ..ProbeOpts::default()
        }),
        "end": probe(ProbeOpts {
            static_mb: end_static,
            objects: end_objects,
            extension: end_extension,
            ..ProbeOpts::default()
        }),
    })
}

pub fn bracket() -> Value {
    bracket_with(100.0, 100.0, 2800, 2800, 150.0, 150.0)
}

pub fn judge(rows: &[Row]) -> Value {
    rss_verdict(
        &samples(rows),
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    )
}

pub fn judge_with_probes(rows: &[Row], probes: &Value) -> Value {
    rss_verdict(
        &samples(rows),
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        probes,
    )
}

pub fn judge_cadence(rows: &[Row], every: i64, warmup: i64) -> Value {
    rss_verdict(
        &samples_with(rows, every, 0.0),
        warmup,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    )
}

pub fn caches_map(entries: &[(&str, Value)]) -> Map<String, Value> {
    let mut map = Map::new();
    for (name, val) in entries {
        map.insert((*name).to_owned(), val.clone());
    }
    map
}
