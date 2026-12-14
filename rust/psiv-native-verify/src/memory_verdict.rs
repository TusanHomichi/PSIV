//! Build-dependent memory evidence policy. Numeric measurements live in
//! `crate::native_rss`; this module alone owns counter capability,
//! normalization charges and the selection of checks that establish a pass.

type Result<T> = std::result::Result<T, String>;

/// Declared availability of a counter on a sample or bracket probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclaredAvailability {
    /// Field omitted (historical receipts came from a debug engine).
    Omitted,
    /// Explicitly reported boolean availability.
    Known(bool),
    /// Present with a non-boolean value (fails closed).
    Invalid,
}

impl DeclaredAvailability {
    fn resolve(self, error: &str) -> Result<bool> {
        match self {
            Self::Omitted => Ok(true),
            Self::Known(value) => Ok(value),
            Self::Invalid => Err(error.into()),
        }
    }
}

/// Verified engine counter capability agreed on by samples and probes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CounterCapability {
    static_available: bool,
}

impl CounterCapability {
    /// Debug engine capability: static-memory and orphan-node counters are active.
    pub const DEBUG: Self = Self {
        static_available: true,
    };
    /// Release engine capability: static-memory and orphan-node counters are unavailable.
    pub const RELEASE: Self = Self {
        static_available: false,
    };

    pub const fn from_static_available(static_available: bool) -> Self {
        Self { static_available }
    }

    pub const fn static_available(self) -> bool {
        self.static_available
    }

    pub const fn orphan_monitor_available(self) -> bool {
        self.static_available
    }

    /// Static-memory normalization charge in KiB for named cache bytes.
    pub fn static_cache_kb(self, cache_bytes: f64) -> f64 {
        if self.static_available && cache_bytes.is_finite() {
            cache_bytes / 1024.0
        } else {
            0.0
        }
    }
}

/// Counter evidence extracted from one replay or bracket probe sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SampleCounterInput {
    pub static_available: DeclaredAvailability,
    pub static_kb: Option<i64>,
    pub orphan_nodes: Option<i64>,
    pub cache_bytes: f64,
}

/// Counter evidence extracted from one bracket probe (`start` or `end`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeCounterInput {
    /// One slot per entry in the probe's sample list (`None` for non-object items).
    pub samples: Vec<Option<SampleCounterInput>>,
    pub orphan_monitor_available: DeclaredAvailability,
    pub orphan_monitor_alive: bool,
}

/// Typed counter-capability input for [`prepare`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PrepareInput {
    /// One slot per entry in the replay sample list (`None` for non-object items).
    pub samples: Option<Vec<Option<SampleCounterInput>>>,
    pub start_probe: Option<ProbeCounterInput>,
    pub end_probe: Option<ProbeCounterInput>,
}

/// Verified counter capability and per-sample normalization charges from [`prepare`].
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedCounters {
    pub capability: CounterCapability,
    pub sample_static_cache_kb: Option<Vec<f64>>,
    pub start_probe_static_cache_kb: Option<Vec<f64>>,
    pub end_probe_static_cache_kb: Option<Vec<f64>>,
}

/// Reason-only diagnostic for a failed bracket probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BracketDiagnostic {
    pub reason: String,
}

/// Typed failure from [`prepare`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparationError {
    pub message: String,
    pub probe_defect: bool,
}

impl PreparationError {
    fn sample(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            probe_defect: false,
        }
    }

    fn probe(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            probe_defect: true,
        }
    }

    /// Reason-only bracket diagnostic when the defect involves a bracket probe.
    pub fn bracket_diagnostic(&self) -> Option<BracketDiagnostic> {
        self.probe_defect.then(|| BracketDiagnostic {
            reason: self.message.clone(),
        })
    }
}

/// Numeric bracket terms checked against bounds by [`finalize_bracket`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BracketCheck {
    pub static_growth_kb: f64,
    pub rust_growth_kb: f64,
    pub bound_mb: f64,
    pub object_bound: i64,
    pub object_growth: i64,
    pub orphan_nodes: i64,
    pub caches_pass: bool,
}

impl BracketCheck {
    fn validate(&self) -> Result<()> {
        if !self.static_growth_kb.is_finite() {
            return Err("bracket lacks static growth".into());
        }
        if !self.rust_growth_kb.is_finite() {
            return Err("bracket lacks Rust growth".into());
        }
        if !self.bound_mb.is_finite() {
            return Err("bracket lacks bound".into());
        }
        Ok(())
    }

    pub fn passes(&self, capability: CounterCapability) -> bool {
        let available = capability.static_available();
        (!available || self.static_growth_kb / 1024.0 <= self.bound_mb)
            && self.rust_growth_kb / 1024.0 <= self.bound_mb
            && self.object_growth <= self.object_bound
            && (!available || self.orphan_nodes == 0)
            && self.caches_pass
    }
}

/// Measured static-counter and orphan-monitor bracket fields governed by policy.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BracketStaticValues {
    pub start_floor_static_mb: f64,
    pub end_floor_static_mb: f64,
    pub static_growth_mb: f64,
    pub total_static_growth_mb: f64,
    pub orphan_nodes: i64,
}

/// Typed bracket input for [`finalize_bracket`].
#[derive(Debug, Clone, PartialEq)]
pub enum BracketInput {
    /// Failed probe diagnostic: carries a text reason and no numeric fields.
    Failed { reason: String },
    /// Settled numeric bracket ready for capability-aware acceptance.
    Measured {
        check: BracketCheck,
        values: BracketStaticValues,
    },
}

/// Policy-finalized numeric bracket acceptance and capability-gated fields.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BracketFinalization {
    pub pass: bool,
    pub static_available: bool,
    pub orphan_monitor_available: bool,
    pub start_floor_static_mb: Option<f64>,
    pub end_floor_static_mb: Option<f64>,
    pub static_growth_mb: Option<f64>,
    pub total_static_growth_mb: Option<f64>,
    pub orphan_nodes: Option<i64>,
}

/// Policy-finalized bracket decision from [`finalize_bracket`].
#[derive(Debug, Clone, PartialEq)]
pub enum BracketDecision {
    /// Failed probe diagnostic (`pass: false`, reason-only).
    Failed { reason: String },
    /// Measured numeric bracket finalized for the run's capability.
    Measured(BracketFinalization),
}

impl BracketDecision {
    pub fn passes(&self) -> bool {
        matches!(self, Self::Measured(finalized) if finalized.pass)
    }
}

/// Unfinalized `godot_static` fields for [`finalize_verdict`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GodotStaticInput {
    pub pass: Option<bool>,
    pub growth_mb: Option<f64>,
}

/// Policy-finalized `godot_static` fields from [`finalize_verdict`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GodotStaticFinalization {
    pub judged: bool,
    pub pass: Option<bool>,
    pub growth_mb: Option<f64>,
}

/// Unfinalized `static_drift` fields for [`finalize_verdict`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StaticDriftInput {
    pub drift_mb: Option<f64>,
    pub within_bound: bool,
}

/// Policy-finalized `static_drift` fields from [`finalize_verdict`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StaticDriftFinalization {
    pub drift_mb: Option<f64>,
    pub within_bound: Option<bool>,
}

/// Unfinalized per-map static fields for [`finalize_verdict`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapStaticInput {
    pub first_floor_static_mb: f64,
    pub static_growth_mb: f64,
}

/// Policy-finalized per-map static fields from [`finalize_verdict`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapStaticFinalization {
    pub first_floor_static_mb: Option<f64>,
    pub static_growth_mb: Option<f64>,
}

/// Typed full-verdict input for [`finalize_verdict`].
#[derive(Debug, Clone, PartialEq)]
pub struct VerdictInput {
    pub rust_heap_pass: Option<bool>,
    pub objects_pass: Option<bool>,
    pub bracket: Option<BracketDecision>,
    pub godot_static: GodotStaticInput,
    pub static_drift: StaticDriftInput,
    pub maps: Vec<MapStaticInput>,
}

/// Policy-finalized full-verdict decision and capability-gated fields.
#[derive(Debug, Clone, PartialEq)]
pub struct VerdictFinalization {
    pub pass: bool,
    pub static_available: bool,
    pub bracket: Option<BracketDecision>,
    pub godot_static: GodotStaticFinalization,
    pub static_drift: StaticDriftFinalization,
    pub maps: Vec<MapStaticFinalization>,
}

/// The static counter's availability the samples agree on, or `None` when
/// there is no sample to say.
fn mode(samples: &[Option<SampleCounterInput>]) -> Result<Option<bool>> {
    let mut available = None;
    for sample in samples.iter().flatten() {
        let current = sample
            .static_available
            .resolve("inconsistent static-memory availability")?;
        if available.is_some_and(|previous| previous != current)
            || (!current && sample.static_kb != Some(0))
        {
            return Err("inconsistent static-memory availability".into());
        }
        available = Some(current);
    }
    Ok(available)
}

fn charges(samples: &[Option<SampleCounterInput>], capability: CounterCapability) -> Vec<f64> {
    samples
        .iter()
        .map(|sample| sample.map_or(0.0, |item| capability.static_cache_kb(item.cache_bytes)))
        .collect()
}

/// Verify counter-capability consistency across replay samples and bracket
/// probes, and compute policy-normalized static cache charges.
pub fn prepare(input: &PrepareInput) -> std::result::Result<PreparedCounters, PreparationError> {
    let mut modes = Vec::new();
    if let Some(samples) = &input.samples {
        let available = mode(samples).map_err(PreparationError::sample)?;
        modes.extend(available);
    }
    for (name, probe) in [
        ("start", input.start_probe.as_ref()),
        ("end", input.end_probe.as_ref()),
    ] {
        let Some(probe) = probe else {
            continue;
        };
        let sampled = mode(&probe.samples)
            .map_err(|error| PreparationError::probe(format!("{name} probe {error}")))?;
        let orphan_available = probe
            .orphan_monitor_available
            .resolve("inconsistent orphan-monitor availability")
            .map_err(PreparationError::probe)?;
        // A probe without samples takes its capability from its monitor.
        let available = sampled.unwrap_or(orphan_available);
        modes.push(available);
        if orphan_available != available {
            return Err(PreparationError::probe(
                "inconsistent orphan-monitor availability",
            ));
        }
        if available && !probe.orphan_monitor_alive {
            return Err(PreparationError::probe(format!(
                "{name} probe its orphan-node monitor did not count a test orphan"
            )));
        }
        if !available
            && probe
                .samples
                .iter()
                .any(|item| item.and_then(|sample| sample.orphan_nodes) != Some(0))
        {
            return Err(PreparationError::probe(
                "an unavailable orphan monitor reported nodes",
            ));
        }
    }
    let available = modes.first().copied().unwrap_or(true);
    if modes.iter().any(|value| *value != available) {
        return Err(PreparationError::probe(
            "samples and probes disagree on static-memory availability",
        ));
    }
    let capability = CounterCapability::from_static_available(available);
    Ok(PreparedCounters {
        capability,
        sample_static_cache_kb: input
            .samples
            .as_deref()
            .map(|samples| charges(samples, capability)),
        start_probe_static_cache_kb: input
            .start_probe
            .as_ref()
            .map(|probe| charges(&probe.samples, capability)),
        end_probe_static_cache_kb: input
            .end_probe
            .as_ref()
            .map(|probe| charges(&probe.samples, capability)),
    })
}

/// Finalize a bracket probe verdict for `capability`.
pub fn finalize_bracket(
    capability: CounterCapability,
    input: BracketInput,
) -> Result<BracketDecision> {
    match input {
        BracketInput::Failed { reason } => {
            if reason.is_empty() {
                return Err("a bracket verdict with a reason must fail with a text reason".into());
            }
            Ok(BracketDecision::Failed { reason })
        }
        BracketInput::Measured { check, values } => {
            check.validate()?;
            let available = capability.static_available();
            Ok(BracketDecision::Measured(BracketFinalization {
                pass: check.passes(capability),
                static_available: available,
                orphan_monitor_available: capability.orphan_monitor_available(),
                start_floor_static_mb: available.then_some(values.start_floor_static_mb),
                end_floor_static_mb: available.then_some(values.end_floor_static_mb),
                static_growth_mb: available.then_some(values.static_growth_mb),
                total_static_growth_mb: available.then_some(values.total_static_growth_mb),
                orphan_nodes: available.then_some(values.orphan_nodes),
            }))
        }
    }
}

/// Finalize a full replay verdict for `capability`.
pub fn finalize_verdict(
    capability: CounterCapability,
    input: VerdictInput,
) -> Result<VerdictFinalization> {
    let available = capability.static_available();
    match &input.bracket {
        Some(BracketDecision::Failed { reason }) if reason.is_empty() => {
            return Err("a bracket verdict with a reason must fail with a text reason".into());
        }
        Some(BracketDecision::Measured(bracket)) => {
            if bracket.static_available != available
                || bracket.orphan_monitor_available != capability.orphan_monitor_available()
            {
                return Err("bracket and verdict disagree on static-memory availability".into());
            }
            if !available
                && (bracket.start_floor_static_mb.is_some()
                    || bracket.end_floor_static_mb.is_some()
                    || bracket.static_growth_mb.is_some()
                    || bracket.total_static_growth_mb.is_some()
                    || bracket.orphan_nodes.is_some())
            {
                return Err("unavailable bracket counters must be redacted".into());
            }
        }
        _ => {}
    }

    // A missing or malformed check never counts as a pass.
    let pass = input.rust_heap_pass == Some(true)
        && input.objects_pass == Some(true)
        && input.bracket.as_ref().is_some_and(BracketDecision::passes)
        && (!available || input.godot_static.pass == Some(true));

    let godot_static = GodotStaticFinalization {
        judged: available,
        pass: available.then_some(input.godot_static.pass).flatten(),
        growth_mb: available.then_some(input.godot_static.growth_mb).flatten(),
    };
    let static_drift = StaticDriftFinalization {
        drift_mb: available.then_some(input.static_drift.drift_mb).flatten(),
        within_bound: available.then_some(input.static_drift.within_bound),
    };
    let maps = input
        .maps
        .iter()
        .map(|map| MapStaticFinalization {
            first_floor_static_mb: available.then_some(map.first_floor_static_mb),
            static_growth_mb: available.then_some(map.static_growth_mb),
        })
        .collect();

    Ok(VerdictFinalization {
        pass,
        static_available: available,
        bracket: input.bracket,
        godot_static,
        static_drift,
        maps,
    })
}
