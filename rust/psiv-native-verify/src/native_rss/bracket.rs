//! Bracket probe floor and verdict calculation (`#92`).
//!
//! Counter preparation and final acceptance are delegated to
//! [`crate::memory_verdict::prepare`] and [`crate::memory_verdict::finalize_bracket`].

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::{CACHE_KEYS, FIELD, PROBE_SAMPLES, Result, json_int, json_int_or_whole_float, mb};
use crate::memory_verdict::{
    self, BracketCheck, BracketDecision, BracketInput, BracketStaticValues, CounterCapability,
    DeclaredAvailability, PrepareInput, ProbeCounterInput, SampleCounterInput,
};

fn declared_availability(value: Option<&Value>) -> DeclaredAvailability {
    match value {
        None => DeclaredAvailability::Omitted,
        Some(Value::Bool(flag)) => DeclaredAvailability::Known(*flag),
        Some(_) => DeclaredAvailability::Invalid,
    }
}

fn sample_cache_bytes(sample: &Map<String, Value>) -> f64 {
    sample
        .get("cache_bytes")
        .and_then(Value::as_f64)
        .or_else(|| {
            sample
                .get("caches")?
                .as_object()?
                .values()
                .try_fold(0.0, |sum, cache| Some(sum + cache.get("bytes")?.as_f64()?))
        })
        .unwrap_or(0.0)
}

fn sample_counter_input(item: &Value) -> Option<SampleCounterInput> {
    let obj = item.as_object()?;
    Some(SampleCounterInput {
        static_available: declared_availability(obj.get("static_available")),
        static_kb: obj.get("static_kb").and_then(Value::as_i64),
        orphan_nodes: obj.get("orphan_nodes").and_then(Value::as_i64),
        cache_bytes: sample_cache_bytes(obj),
    })
}

fn probe_counter_input(probes: &Value, name: &str) -> Option<ProbeCounterInput> {
    let probe = probes.as_object()?.get(name)?.as_object()?;
    let samples = probe.get("samples")?.as_array()?;
    Some(ProbeCounterInput {
        samples: samples.iter().map(sample_counter_input).collect(),
        orphan_monitor_available: declared_availability(probe.get("orphan_monitor_available")),
        orphan_monitor_alive: probe.get("orphan_monitor_alive") == Some(&Value::Bool(true)),
    })
}

pub(super) fn prepare_input(samples: Option<&[Value]>, probes: &Value) -> PrepareInput {
    PrepareInput {
        samples: samples.map(|items| items.iter().map(sample_counter_input).collect()),
        start_probe: probe_counter_input(probes, "start"),
        end_probe: probe_counter_input(probes, "end"),
    }
}

#[derive(Debug, Clone, Copy)]
struct CacheReading {
    entries: i64,
    textures: i64,
    nodes: i64,
    other_objects: i64,
    bytes: i64,
    ceiling: i64,
    objects: i64,
}

fn probe_caches(sample: &Map<String, Value>) -> Option<BTreeMap<String, CacheReading>> {
    let caches = sample.get("caches")?.as_object()?;
    if caches.is_empty() {
        return None;
    }
    let mut out = BTreeMap::new();
    for (name, cache) in caches {
        let cache = cache.as_object()?;
        let mut vals = [0_i64; 6];
        for (slot, key) in vals.iter_mut().zip(CACHE_KEYS) {
            *slot = json_int_or_whole_float(cache.get(key)?)?;
        }
        out.insert(
            name.clone(),
            CacheReading {
                entries: vals[0],
                textures: vals[1],
                nodes: vals[2],
                other_objects: vals[3],
                bytes: vals[4],
                ceiling: vals[5],
                objects: 0,
            },
        );
    }
    Some(out)
}

struct ProbeFloor {
    rss_kb: i64,
    static_kb: i64,
    objects: i64,
    orphan_nodes: i64,
    objects_outside_caches: i64,
    static_outside_caches_kb: f64,
    rust_live_kb: f64,
    residual_kb: f64,
    nodes: Option<i64>,
    caches: BTreeMap<String, CacheReading>,
    objects_per_texture: i64,
}

struct ParsedProbeSample {
    rss_kb: i64,
    static_kb: i64,
    objects: i64,
    orphan_nodes: i64,
    rust_live_bytes: i64,
    static_cache_kb: f64,
    nodes: Option<i64>,
}

fn parse_probe_sample(item: &Value, static_cache_kb: f64) -> Result<ParsedProbeSample> {
    let err = || "a sample off the open field or unreadable".to_owned();
    let obj = item.as_object().ok_or_else(err)?;
    if obj.get("activity").and_then(Value::as_str) != Some(FIELD) {
        return Err(err());
    }
    let rss_kb = obj.get("rss_kb").and_then(json_int).ok_or_else(err)?;
    let static_kb = obj.get("static_kb").and_then(json_int).ok_or_else(err)?;
    let objects = obj.get("objects").and_then(json_int).ok_or_else(err)?;
    let orphan_nodes = obj.get("orphan_nodes").and_then(json_int).ok_or_else(err)?;
    let rust_live_bytes = obj
        .get("rust_live_bytes")
        .and_then(json_int)
        .ok_or_else(err)?;
    if rss_kb <= 0 {
        return Err(err());
    }
    Ok(ParsedProbeSample {
        rss_kb,
        static_kb,
        objects,
        orphan_nodes,
        rust_live_bytes,
        static_cache_kb,
        nodes: obj.get("nodes").and_then(json_int),
    })
}

fn probe_floor(probe: Option<&Value>, static_cache_kb: Option<&[f64]>) -> Result<ProbeFloor> {
    let Some(probe) = probe.and_then(Value::as_object) else {
        return Err("missing".into());
    };
    if probe.get("settled") != Some(&Value::Bool(true)) {
        let reason = match probe.get("reason") {
            None => "no reason given".to_owned(),
            Some(Value::String(text)) => text.clone(),
            Some(Value::Null) => "None".to_owned(),
            Some(other) => other.to_string(),
        };
        return Err(format!("never settled on the open field ({reason})"));
    }
    let Some(raw_samples) = probe.get("samples").and_then(Value::as_array) else {
        return Err(format!("fewer than {PROBE_SAMPLES} samples"));
    };
    if raw_samples.len() < PROBE_SAMPLES {
        return Err(format!("fewer than {PROBE_SAMPLES} samples"));
    }
    let charges = static_cache_kb.unwrap_or(&[]);
    debug_assert_eq!(charges.len(), raw_samples.len());
    let samples: Vec<ParsedProbeSample> = raw_samples
        .iter()
        .enumerate()
        .map(|(index, item)| parse_probe_sample(item, charges.get(index).copied().unwrap_or(0.0)))
        .collect::<Result<_>>()?;
    let mut caches = Vec::with_capacity(raw_samples.len());
    for item in raw_samples {
        let obj = item.as_object().expect("validated above");
        let Some(parsed) = probe_caches(obj) else {
            return Err("a sample without its named caches".into());
        };
        caches.push(parsed);
    }
    let per_texture = match probe.get("objects_per_texture").and_then(json_int) {
        Some(value) if value >= 1 => value,
        _ => return Err("no measured objects per texture".into()),
    };
    for item_caches in &mut caches {
        for cache in item_caches.values_mut() {
            let objects = cache
                .textures
                .checked_mul(per_texture)
                .and_then(|v| v.checked_add(cache.nodes))
                .and_then(|v| v.checked_add(cache.other_objects))
                .ok_or_else(|| {
                    "a probe's named caches exceed its objects or static memory".to_owned()
                })?;
            cache.objects = objects;
        }
    }
    let mut outside = Vec::with_capacity(samples.len());
    let mut outside_kb = Vec::with_capacity(samples.len());
    for (sample, item_caches) in samples.iter().zip(&caches) {
        let cache_objects: i128 = item_caches
            .values()
            .map(|cache| i128::from(cache.objects))
            .sum();
        let unnamed_objects = i128::from(sample.objects) - cache_objects;
        let unnamed_kb = sample.static_kb as f64 - sample.static_cache_kb;
        if unnamed_objects < 0 || unnamed_kb < 0.0 {
            return Err("a probe's named caches exceed its objects or static memory".into());
        }
        let unnamed_objects = i64::try_from(unnamed_objects)
            .map_err(|_| "a probe's named caches exceed its objects or static memory".to_owned())?;
        outside.push(unnamed_objects);
        outside_kb.push(unnamed_kb);
    }
    let nodes = if samples.iter().all(|s| s.nodes.is_some()) {
        samples.iter().filter_map(|s| s.nodes).min()
    } else {
        None
    };
    let rust_live_min = samples.iter().map(|s| s.rust_live_bytes).min().unwrap();
    let residual_min = samples
        .iter()
        .map(|s| s.rss_kb as f64 - s.static_kb as f64 - s.rust_live_bytes as f64 / 1024.0)
        .fold(f64::INFINITY, f64::min);
    Ok(ProbeFloor {
        rss_kb: samples.iter().map(|s| s.rss_kb).min().unwrap(),
        static_kb: samples.iter().map(|s| s.static_kb).min().unwrap(),
        objects: samples.iter().map(|s| s.objects).min().unwrap(),
        orphan_nodes: samples.iter().map(|s| s.orphan_nodes).min().unwrap(),
        objects_outside_caches: outside.into_iter().min().unwrap(),
        static_outside_caches_kb: outside_kb.into_iter().fold(f64::INFINITY, f64::min),
        rust_live_kb: rust_live_min as f64 / 1024.0,
        residual_kb: residual_min,
        nodes,
        caches: caches.pop().unwrap(),
        objects_per_texture: per_texture,
    })
}

/// Evaluate pre-prepared probes and return both the typed policy decision and
/// its serialized bracket receipt.
pub(super) fn bracket_verdict_prepared(
    probes: &Value,
    bound_mb: f64,
    object_bound: i64,
    capability: CounterCapability,
    start_cache_kb: Option<&[f64]>,
    end_cache_kb: Option<&[f64]>,
) -> (BracketDecision, Value) {
    let probe_obj = probes.as_object();
    let start_res = probe_floor(probe_obj.and_then(|p| p.get("start")), start_cache_kb);
    let end_res = probe_floor(probe_obj.and_then(|p| p.get("end")), end_cache_kb);
    let (start, end) = match (start_res, end_res) {
        (Ok(start), Ok(end)) => (start, end),
        (start_res, end_res) => {
            let mut reasons = Vec::new();
            if let Err(why) = start_res {
                reasons.push(format!("start probe {why}"));
            }
            if let Err(why) = end_res {
                reasons.push(format!("end probe {why}"));
            }
            let reason = reasons.join("; ");
            let decision = match memory_verdict::finalize_bracket(
                capability,
                BracketInput::Failed {
                    reason: reason.clone(),
                },
            ) {
                Ok(decision) => decision,
                Err(error) => BracketDecision::Failed { reason: error },
            };
            let json = match &decision {
                BracketDecision::Failed { reason } => json!({"pass": false, "reason": reason}),
                BracketDecision::Measured(_) => unreachable!("failed input stays failed"),
            };
            return (decision, json);
        }
    };

    let static_growth_kb = end.static_outside_caches_kb - start.static_outside_caches_kb;
    let rust_growth_kb = end.rust_live_kb - start.rust_live_kb;
    let object_growth = end.objects_outside_caches - start.objects_outside_caches;
    let mut cache_names: BTreeSet<&str> = BTreeSet::new();
    for name in start.caches.keys() {
        cache_names.insert(name.as_str());
    }
    for name in end.caches.keys() {
        cache_names.insert(name.as_str());
    }
    let mut caches = Map::new();
    let mut caches_pass = true;
    for name in cache_names {
        match (start.caches.get(name), end.caches.get(name)) {
            (Some(before), Some(after)) => {
                let pass = before.entries.max(after.entries) <= after.ceiling;
                caches_pass &= pass;
                caches.insert(
                    name.to_owned(),
                    json!({
                        "entries": [before.entries, after.entries],
                        "objects": [before.objects, after.objects],
                        "mb": [
                            mb(before.bytes as f64 / 1024.0),
                            mb(after.bytes as f64 / 1024.0)
                        ],
                        "ceiling": after.ceiling,
                        "pass": pass,
                    }),
                );
            }
            _ => {
                caches_pass = false;
                caches.insert(
                    name.to_owned(),
                    json!({"pass": false, "reason": "reported by one probe only"}),
                );
            }
        }
    }
    let orphans = start.orphan_nodes.max(end.orphan_nodes);
    let node_growth = start.nodes.zip(end.nodes).map(|(s, e)| e - s);
    let input = BracketInput::Measured {
        check: BracketCheck {
            static_growth_kb,
            rust_growth_kb,
            bound_mb,
            object_bound,
            object_growth,
            orphan_nodes: orphans,
            caches_pass,
        },
        values: BracketStaticValues {
            start_floor_static_mb: mb(start.static_kb as f64),
            end_floor_static_mb: mb(end.static_kb as f64),
            static_growth_mb: mb(static_growth_kb),
            total_static_growth_mb: mb((end.static_kb - start.static_kb) as f64),
            orphan_nodes: orphans,
        },
    };
    match memory_verdict::finalize_bracket(capability, input) {
        Ok(decision @ BracketDecision::Measured(finalized)) => {
            let verdict = json!({
                "pass": finalized.pass,
                "static_available": finalized.static_available,
                "orphan_monitor_available": finalized.orphan_monitor_available,
                "start_floor": {
                    "static_mb": finalized.start_floor_static_mb,
                    "objects": start.objects,
                    "rust_live_mb": mb(start.rust_live_kb),
                    "residual_mb": mb(start.residual_kb),
                    "rss_mb": mb(start.rss_kb as f64),
                },
                "end_floor": {
                    "static_mb": finalized.end_floor_static_mb,
                    "objects": end.objects,
                    "rust_live_mb": mb(end.rust_live_kb),
                    "residual_mb": mb(end.residual_kb),
                    "rss_mb": mb(end.rss_kb as f64),
                },
                "static_growth_mb": finalized.static_growth_mb,
                "rust_live_growth_mb": mb(rust_growth_kb),
                "residual_growth_mb": mb(end.residual_kb - start.residual_kb),
                "object_growth": object_growth,
                "total_static_growth_mb": finalized.total_static_growth_mb,
                "total_object_growth": end.objects - start.objects,
                "node_growth": node_growth,
                "orphan_nodes": finalized.orphan_nodes,
                "objects_per_texture": [start.objects_per_texture, end.objects_per_texture],
                "caches": Value::Object(caches),
            });
            (decision, verdict)
        }
        Ok(BracketDecision::Failed { reason }) => {
            let json = json!({"pass": false, "reason": reason});
            (BracketDecision::Failed { reason }, json)
        }
        Err(error) => {
            let json = json!({"pass": false, "reason": error});
            (BracketDecision::Failed { reason: error }, json)
        }
    }
}

/// When a caller requests only the diagnostic bracket, require the same
/// two readable probe floors without imposing a growth bound.
pub(crate) fn validate_measurements(probes: &Value) -> Result<()> {
    let prepared = memory_verdict::prepare(&prepare_input(None, probes))
        .map_err(|error| error.message.to_string())?;
    for (name, charges) in [
        ("start", prepared.start_probe_static_cache_kb.as_deref()),
        ("end", prepared.end_probe_static_cache_kb.as_deref()),
    ] {
        probe_floor(probes.get(name), charges).map_err(|why| format!("{name} probe {why}"))?;
    }
    Ok(())
}

/// The end probe over the start probe, outside the named caches.
///
/// Counter preparation and final acceptance are delegated to
/// [`memory_verdict::prepare`] and [`memory_verdict::finalize_bracket`].
pub fn bracket_verdict(probes: &Value, bound_mb: f64, object_bound: i64) -> Value {
    let prepared = match memory_verdict::prepare(&prepare_input(None, probes)) {
        Ok(prepared) => prepared,
        Err(error) => return json!({"pass": false, "reason": error.message}),
    };
    bracket_verdict_prepared(
        probes,
        bound_mb,
        object_bound,
        prepared.capability,
        prepared.start_probe_static_cache_kb.as_deref(),
        prepared.end_probe_static_cache_kb.as_deref(),
    )
    .1
}
