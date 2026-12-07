//! Build-dependent memory evidence policy. Numeric debug-era diagnostics live
//! in the existing replay adapter; this module alone owns counter capability,
//! normalization charges and the selection of checks that establish a pass.

use serde_json::{Value, json};

type Result<T> = std::result::Result<T, String>;

struct Bracket {
    static_growth_kb: f64,
    rust_growth_kb: f64,
    bound_mb: f64,
    object_bound: i64,
    object_growth: i64,
    orphan_nodes: i64,
    caches_pass: bool,
}

impl Bracket {
    fn from_request(request: &Value, verdict: &Value) -> Result<Self> {
        let static_growth_kb = request
            .get("static_growth_kb")
            .and_then(Value::as_f64)
            .ok_or("bracket lacks static growth")?;
        let rust_growth_kb = request
            .get("rust_growth_kb")
            .and_then(Value::as_f64)
            .ok_or("bracket lacks Rust growth")?;
        let bound_mb = request
            .get("bound_mb")
            .and_then(Value::as_f64)
            .ok_or("bracket lacks bound")?;
        let object_bound = request
            .get("object_bound")
            .and_then(Value::as_i64)
            .ok_or("bracket lacks object bound")?;
        let object_growth = verdict
            .get("object_growth")
            .and_then(Value::as_i64)
            .ok_or("bracket lacks object growth")?;
        let orphan_nodes = verdict
            .get("orphan_nodes")
            .and_then(Value::as_i64)
            .ok_or("bracket lacks orphan count")?;
        let caches = verdict
            .get("caches")
            .and_then(Value::as_object)
            .ok_or("bracket lacks caches")?;
        Ok(Self {
            static_growth_kb,
            rust_growth_kb,
            bound_mb,
            object_bound,
            object_growth,
            orphan_nodes,
            caches_pass: caches
                .values()
                .all(|cache| cache.get("pass") == Some(&Value::Bool(true))),
        })
    }

    fn passes(&self, available: bool) -> bool {
        (!available || self.static_growth_kb / 1024.0 <= self.bound_mb)
            && self.rust_growth_kb / 1024.0 <= self.bound_mb
            && self.object_growth <= self.object_bound
            && (!available || self.orphan_nodes == 0)
            && self.caches_pass
    }
}

/// The static counter's availability the samples agree on, or `None` when
/// there is no sample to say.
fn mode(samples: &[Value]) -> Result<Option<bool>> {
    let mut available = None;
    for sample in samples {
        let Some(sample) = sample.as_object() else {
            continue;
        };
        let current = match sample.get("static_available") {
            None => true, // Historical receipts came from a debug engine.
            Some(Value::Bool(value)) => *value,
            _ => return Err("inconsistent static-memory availability".into()),
        };
        if available.is_some_and(|previous| previous != current)
            || (!current && sample.get("static_kb").and_then(Value::as_i64) != Some(0))
        {
            return Err("inconsistent static-memory availability".into());
        }
        available = Some(current);
    }
    Ok(available)
}

fn charge(sample: &mut Value, available: bool) {
    let Some(sample) = sample.as_object_mut() else {
        return;
    };
    let bytes = sample
        .get("cache_bytes")
        .and_then(Value::as_f64)
        .or_else(|| {
            sample
                .get("caches")?
                .as_object()?
                .values()
                .try_fold(0.0, |sum, cache| Some(sum + cache.get("bytes")?.as_f64()?))
        })
        .unwrap_or(0.0);
    sample.insert(
        "static_cache_kb".into(),
        json!(if available { bytes / 1024.0 } else { 0.0 }),
    );
}

fn preparation_error(message: &str, probe: bool) -> Value {
    let mut response = json!({"error": message});
    if probe {
        response["bracket"] = json!({"pass": false, "reason": message});
    }
    response
}

fn prepare(mut request: Value) -> Value {
    let mut modes = Vec::new();
    if let Some(samples) = request.get("samples").and_then(Value::as_array) {
        match mode(samples) {
            Ok(available) => modes.extend(available),
            Err(error) => return preparation_error(&error, false),
        }
    }
    if let Some(probes) = request.get_mut("probes").and_then(Value::as_object_mut) {
        for name in ["start", "end"] {
            let Some(probe) = probes.get_mut(name).and_then(Value::as_object_mut) else {
                continue;
            };
            let Some(samples) = probe.get_mut("samples").and_then(Value::as_array_mut) else {
                continue;
            };
            let sampled = match mode(samples) {
                Ok(sampled) => sampled,
                Err(error) => return preparation_error(&format!("{name} probe {error}"), true),
            };
            let orphan_available = match probe.get("orphan_monitor_available") {
                None => true,
                Some(Value::Bool(value)) => *value,
                _ => {
                    return preparation_error("inconsistent orphan-monitor availability", true);
                }
            };
            // A probe without samples takes its capability from its monitor.
            let available = sampled.unwrap_or(orphan_available);
            modes.push(available);
            if orphan_available != available {
                return preparation_error("inconsistent orphan-monitor availability", true);
            }
            if available && probe.get("orphan_monitor_alive") != Some(&Value::Bool(true)) {
                return preparation_error(
                    &format!("{name} probe its orphan-node monitor did not count a test orphan"),
                    true,
                );
            }
            if !available {
                let samples = probe["samples"].as_array().expect("checked above");
                if samples
                    .iter()
                    .any(|item| item.get("orphan_nodes").and_then(Value::as_i64) != Some(0))
                {
                    return preparation_error("an unavailable orphan monitor reported nodes", true);
                }
            }
            for sample in probe["samples"].as_array_mut().expect("checked above") {
                charge(sample, available);
            }
        }
    }
    let available = modes.first().copied().unwrap_or(true);
    if modes.iter().any(|value| *value != available) {
        return preparation_error(
            "samples and probes disagree on static-memory availability",
            true,
        );
    }
    if let Some(samples) = request.get_mut("samples").and_then(Value::as_array_mut) {
        for sample in samples {
            charge(sample, available);
        }
    }
    json!({"samples": request.get("samples"), "probes": request.get("probes"),
              "static_available": available})
}

fn unavailable_bracket(verdict: &mut Value) {
    if let Some(verdict) = verdict.as_object_mut() {
        for key in ["static_growth_mb", "total_static_growth_mb", "orphan_nodes"] {
            if let Some(value) = verdict.get_mut(key) {
                *value = Value::Null;
            }
        }
        for key in ["start_floor", "end_floor"] {
            if let Some(floor) = verdict.get_mut(key).and_then(Value::as_object_mut) {
                floor.insert("static_mb".into(), Value::Null);
            }
        }
    }
}

fn finalize(request: Value) -> Result<Value> {
    let available = request
        .get("static_available")
        .and_then(Value::as_bool)
        .ok_or("finalize needs a boolean static_available")?;
    let bracket_only = request
        .get("bracket_only")
        .and_then(Value::as_bool)
        .ok_or("finalize needs a boolean bracket_only")?;
    let mut verdict = request
        .get("verdict")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or("finalize needs a verdict object")?;
    if bracket_only {
        // Failure verdicts carry a reason rather than numeric bracket terms;
        // a reason beside any other pass is no failure verdict.
        if let Some(reason) = verdict.get("reason") {
            if verdict.get("pass") != Some(&Value::Bool(false)) || !reason.is_string() {
                return Err("a bracket verdict with a reason must fail with a text reason".into());
            }
            return Ok(verdict);
        }
        let bracket = Bracket::from_request(&request, &verdict)?;
        verdict["pass"] = json!(bracket.passes(available));
        verdict["static_available"] = json!(available);
        verdict["orphan_monitor_available"] = json!(available);
        if !available {
            unavailable_bracket(&mut verdict);
        }
        return Ok(verdict);
    }
    let mut parts = vec!["rust_heap", "bracket", "objects"];
    if available {
        parts.push("godot_static");
    }
    // A missing or malformed check never counts as a pass.
    verdict["pass"] = json!(
        parts
            .iter()
            .all(|part| verdict.get(part).and_then(|value| value.get("pass"))
                == Some(&Value::Bool(true)))
    );
    verdict["static_available"] = json!(available);
    if let Some(term) = verdict
        .get_mut("godot_static")
        .and_then(Value::as_object_mut)
    {
        term.insert("judged".into(), json!(available));
        if !available {
            term.insert("pass".into(), Value::Null);
            term.insert("growth_mb".into(), Value::Null);
        }
    }
    if !available {
        if let Some(bracket) = verdict.get_mut("bracket") {
            unavailable_bracket(bracket);
        }
        if let Some(drift) = verdict
            .get_mut("static_drift")
            .and_then(Value::as_object_mut)
        {
            for key in ["drift_mb", "within_bound"] {
                drift.insert(key.into(), Value::Null);
            }
        }
        if let Some(maps) = verdict.get_mut("maps").and_then(Value::as_object_mut) {
            for map in maps.values_mut().filter_map(Value::as_object_mut) {
                for key in ["first_floor_static_mb", "static_growth_mb"] {
                    map.insert(key.into(), Value::Null);
                }
            }
        }
    }
    Ok(verdict)
}

/// A request-level error is explicit JSON and can never be read as a pass.
pub fn evaluate(request: Value) -> Value {
    let result = match request.get("operation").and_then(Value::as_str) {
        Some("identity") => Ok(crate::identity::build_inputs()),
        Some("prepare") => Ok(prepare(request)),
        Some("finalize") => finalize(request),
        _ => Err("unknown memory policy operation".into()),
    };
    result.unwrap_or_else(|error| json!({"error": error}))
}
