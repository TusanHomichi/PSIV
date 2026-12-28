//! Mount-time compilation, ABI validation, owner-asset binding, and dry-run
//! `ProviderRegistry` verification for sandboxed `kit-wasm` providers declared
//! under `rules/*.json` (`wasm_providers`).

use super::{
    CAP_SIM_BATTLE, CAP_WASM_BATTLE, CompiledProvider, PROVIDER_BATTLE_DAMAGE,
    PROVIDER_BATTLE_REWARDS,
};
use crate::mods::ModError;
use kit_diag::suggest::closest;
use kit_pack::{Content, PackId, PackKind, RelPath};
use kit_runtime::{PackOrderGraph, ProviderRegistry, ProviderSlotId, ProviderSource};
use kit_wasm::{CompiledModule, WasmEngine, WasmPolicy};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use wasmparser::{CompositeInnerType, ExternalKind, Parser, Payload, TypeRef, ValType};

/// Host import namespace exposed to PSIV WASM providers.
pub const PSIV_WASM_IMPORT_MODULE: &str = "psiv";
/// Default per-call fuel budget when `call_fuel` is omitted.
pub const DEFAULT_WASM_CALL_FUEL: u64 = 50_000;
/// Upper bound on pack-configured per-call fuel.
pub const MAX_WASM_CALL_FUEL: u64 = 200_000;

/// Supported WASM provider slots.
pub const KNOWN_WASM_PROVIDER_SLOTS: &[&str] = &[PROVIDER_BATTLE_DAMAGE, PROVIDER_BATTLE_REWARDS];

/// Declarative `wasm_providers.<slot>` entry in `rules/*.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WasmProviderSpec {
    /// Pack-relative path to the binary `.wasm` module owned by this pack
    /// (for example `"wasm/damage.wasm"` inside `assets/wasm/damage.wasm` for an
    /// overlay, or `wasm/damage.wasm` inside a sandbox/total-conversion root).
    pub module: String,
    /// Exported WebAssembly function name with ABI `(i32, i32, i32, i32) -> i32`.
    pub export: String,
    /// Optional per-call fuel budget (`1..=200_000`; defaults to `50_000`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_fuel: Option<u64>,
}

/// Mount-compiled, ABI-verified, immutable WASM provider ready for per-call
/// runtime instantiation without reopening disk files.
#[derive(Debug, Clone)]
pub struct CompiledWasmProvider {
    /// Load-order layer (`0` = root, `1..` = overlays).
    pub layer: usize,
    /// Owning pack identifier.
    pub pack: PackId,
    /// Provider identifier registered in `ProviderRegistry` (`wasm:<pack>:<slot>`).
    pub provider_id: String,
    /// Source document path (`rules/*.json`).
    pub source_doc: String,
    /// Target provider slot (`battle.damage` or `battle.rewards`).
    pub slot: String,
    /// Pack-relative module asset path.
    pub module_path: String,
    /// Exported function name validated at staging time.
    pub export: String,
    /// Validated per-call fuel budget.
    pub call_fuel: u64,
    /// Eagerly compiled immutable `kit-wasm` module.
    pub module: Arc<CompiledModule>,
}

impl PartialEq for CompiledWasmProvider {
    fn eq(&self, other: &Self) -> bool {
        self.layer == other.layer
            && self.pack == other.pack
            && self.provider_id == other.provider_id
            && self.source_doc == other.source_doc
            && self.slot == other.slot
            && self.module_path == other.module_path
            && self.export == other.export
            && self.call_fuel == other.call_fuel
            && self.module.sha256() == other.module.sha256()
    }
}

impl Eq for CompiledWasmProvider {}

/// Deterministic `kit-wasm` sandbox policy shared between staging compilation
/// and runtime instantiation.
#[must_use]
pub fn psiv_wasm_policy() -> WasmPolicy {
    WasmPolicy::default().allow_import_module(PSIV_WASM_IMPORT_MODULE)
}

/// Shared process-wide deterministic [`WasmEngine`] so modules compiled during
/// pack mounting share the exact engine used at runtime instantiation.
#[must_use]
pub fn psiv_wasm_engine() -> &'static WasmEngine {
    static ENGINE: OnceLock<WasmEngine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        WasmEngine::new(psiv_wasm_policy()).expect("PSIV default WasmPolicy must be valid")
    })
}

/// Validates and compiles winning `wasm_providers` declarations, enforces
/// capability grants, owner-asset binding, exact export/import ABIs, and runs a
/// staging-time dry-run `ProviderRegistry` build across both declarative and
/// WASM providers.
pub(super) fn compile_wasm_providers(
    content: &Content,
    layer_packs: &[PackId],
    layer_caps: &[BTreeSet<String>],
    layer_order_edges: &[(usize, usize)],
    winning_wasm: BTreeMap<String, (WasmProviderSpec, usize, String)>,
    declarative_providers: &[CompiledProvider],
) -> Result<Vec<CompiledWasmProvider>, ModError> {
    let mut compiled = Vec::with_capacity(winning_wasm.len());

    for (slot, (spec, layer, doc)) in winning_wasm {
        let pack = &layer_packs[layer];
        if layer == 0
            && content
                .packs
                .first()
                .is_some_and(|root| root.kind == PackKind::Base)
        {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!("base root packs cannot declare executable WASM provider `{slot}`"),
            ));
        }

        if !KNOWN_WASM_PROVIDER_SLOTS.contains(&slot.as_str()) {
            let hint = closest(&slot, KNOWN_WASM_PROVIDER_SLOTS.iter().copied())
                .map(|s| format!(" (did you mean `{s}`?)"))
                .unwrap_or_default();
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!("unknown WASM provider slot `{slot}`{hint}"),
            ));
        }

        let caps = layer_caps.get(layer);
        if !caps.is_some_and(|c| c.contains(CAP_WASM_BATTLE)) {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "WASM provider for `{slot}` requires capability `{CAP_WASM_BATTLE}` in `mod.json`"
                ),
            ));
        }
        if !caps.is_some_and(|c| c.contains(CAP_SIM_BATTLE)) {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "WASM provider for `{slot}` requires capability `{CAP_SIM_BATTLE}` in `mod.json`"
                ),
            ));
        }

        if spec.export.is_empty() || spec.export.len() > 128 {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "WASM provider `{slot}` export name `{}` must be 1..=128 bytes",
                    spec.export
                ),
            ));
        }

        let call_fuel = match spec.call_fuel {
            Some(0) => {
                return Err(ModError::new(
                    pack.as_str(),
                    &doc,
                    format!("WASM provider `{slot}` `call_fuel` must be at least 1"),
                ));
            }
            Some(fuel) if fuel > MAX_WASM_CALL_FUEL => {
                return Err(ModError::new(
                    pack.as_str(),
                    &doc,
                    format!(
                        "WASM provider `{slot}` `call_fuel` ({fuel}) exceeds maximum of {MAX_WASM_CALL_FUEL}"
                    ),
                ));
            }
            Some(fuel) => fuel,
            None => DEFAULT_WASM_CALL_FUEL,
        };

        let rel_path = RelPath::parse(&spec.module).map_err(|err| {
            ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "WASM provider `{slot}` has invalid module path `{}` ({err:?})",
                    spec.module
                ),
            )
        })?;
        if !rel_path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wasm"))
        {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "WASM provider `{slot}` module `{}` must end with `.wasm`",
                    spec.module
                ),
            ));
        }

        let Some(asset) = content.asset(&rel_path) else {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "WASM provider `{slot}` module `{}` was not found in mounted pack assets",
                    spec.module
                ),
            ));
        };
        if asset.layer != layer {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "WASM provider `{slot}` owned by `{pack}` cannot execute `{}` supplied by `{}` (cross-pack WASM asset binding is forbidden)",
                    spec.module, asset.pack
                ),
            ));
        }

        let bytes = asset.read().map_err(|err| {
            ModError::new(
                pack.as_str(),
                &spec.module,
                format!("failed to read WASM provider `{slot}` module: {err}"),
            )
        })?;

        let compiled_module = psiv_wasm_engine()
            .compile(pack.clone(), layer, &bytes)
            .map_err(|err| {
                ModError::new(
                    pack.as_str(),
                    &spec.module,
                    format!("WASM provider `{slot}` failed sandbox validation: {err}"),
                )
            })?;

        validate_wasm_abi(&bytes, &spec.export).map_err(|reason| {
            ModError::new(
                pack.as_str(),
                &spec.module,
                format!("WASM provider `{slot}` ABI error: {reason}"),
            )
        })?;

        let provider_id = format!("wasm:{pack}:{slot}");
        if provider_id.len() > 128 {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!("WASM provider id `{provider_id}` exceeds maximum length of 128 bytes"),
            ));
        }

        compiled.push(CompiledWasmProvider {
            layer,
            pack: pack.clone(),
            provider_id,
            source_doc: doc,
            slot,
            module_path: spec.module,
            export: spec.export,
            call_fuel,
            module: Arc::new(compiled_module),
        });
    }

    // Dry-run ProviderRegistry construction across both declarative and WASM
    // providers so provider ID bounds, slot conflicts, and ordering rules are
    // caught eagerly at mount time.
    if !compiled.is_empty() || !declarative_providers.is_empty() {
        let order = PackOrderGraph::from_layers(layer_packs.to_vec(), layer_order_edges)
            .map_err(|err| ModError::new("mods", "rules", err.to_string()))?;
        let mut builder = ProviderRegistry::builder();
        for prov in declarative_providers {
            let slot = ProviderSlotId::new(&prov.slot).map_err(|err| {
                ModError::new(prov.pack.as_str(), &prov.source_doc, err.to_string())
            })?;
            builder.register(
                slot,
                ProviderSource {
                    layer: prov.layer,
                    pack: prov.pack.clone(),
                    provider_id: prov.provider_id.clone(),
                },
                (),
            );
        }
        for prov in &compiled {
            let slot = ProviderSlotId::new(&prov.slot).map_err(|err| {
                ModError::new(prov.pack.as_str(), &prov.source_doc, err.to_string())
            })?;
            builder.register(
                slot,
                ProviderSource {
                    layer: prov.layer,
                    pack: prov.pack.clone(),
                    provider_id: prov.provider_id.clone(),
                },
                (),
            );
        }
        if let Err(errs) = builder.build(&order) {
            let detail = errs
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            let (pack_id, doc) = compiled
                .first()
                .map(|p| (p.pack.as_str(), p.source_doc.as_str()))
                .or_else(|| {
                    declarative_providers
                        .first()
                        .map(|p| (p.pack.as_str(), p.source_doc.as_str()))
                })
                .unwrap_or(("mods", "rules"));
            return Err(ModError::new(pack_id, doc, detail));
        }
    }

    Ok(compiled)
}

/// Validates with `wasmparser` that:
/// 1. Every `"psiv"` import matches one of PSIV's documented host ABI functions
///    with exact parameter/result types.
/// 2. The declared `export_name` is an [`ExternalKind::Func`] with exact ABI
///    `(i32, i32, i32, i32) -> i32`.
fn validate_wasm_abi(bytes: &[u8], export_name: &str) -> Result<(), String> {
    let mut func_types: Vec<(Vec<ValType>, Vec<ValType>)> = Vec::new();
    let mut func_type_indices: Vec<u32> = Vec::new();
    let mut matched_export_fn_index: Option<u32> = None;
    let mut matched_non_func = false;

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.map_err(|err| format!("failed to parse WASM sections: {err}"))?;
        match payload {
            Payload::TypeSection(reader) => {
                for rec_group in reader {
                    let rec_group = rec_group.map_err(|err| err.to_string())?;
                    for sub_ty in rec_group.into_types() {
                        match sub_ty.composite_type.inner {
                            CompositeInnerType::Func(func_ty) => {
                                func_types
                                    .push((func_ty.params().to_vec(), func_ty.results().to_vec()));
                            }
                            _ => {
                                func_types.push((Vec::new(), Vec::new()));
                            }
                        }
                    }
                }
            }
            Payload::ImportSection(reader) => {
                for import in reader {
                    let import = import.map_err(|err| err.to_string())?;
                    match import.ty {
                        TypeRef::Func(type_idx) => {
                            let Some((params, results)) = func_types.get(type_idx as usize) else {
                                return Err(format!(
                                    "import `{}.{}` references unknown type index {type_idx}",
                                    import.module, import.name
                                ));
                            };
                            validate_psiv_import(import.module, import.name, params, results)?;
                            func_type_indices.push(type_idx);
                        }
                        _ => {
                            return Err(format!(
                                "import `{}.{}` must be a function import",
                                import.module, import.name
                            ));
                        }
                    }
                }
            }
            Payload::FunctionSection(reader) => {
                for type_idx in reader {
                    let type_idx = type_idx.map_err(|err| err.to_string())?;
                    func_type_indices.push(type_idx);
                }
            }
            Payload::ExportSection(reader) => {
                for export in reader {
                    let export = export.map_err(|err| err.to_string())?;
                    if export.name == export_name {
                        match export.kind {
                            ExternalKind::Func => matched_export_fn_index = Some(export.index),
                            _ => matched_non_func = true,
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if matched_non_func {
        return Err(format!(
            "export `{export_name}` is not a WebAssembly function"
        ));
    }
    let Some(fn_idx) = matched_export_fn_index else {
        return Err(format!(
            "missing required exported function `{export_name}`"
        ));
    };
    let Some(&type_idx) = func_type_indices.get(fn_idx as usize) else {
        return Err(format!(
            "exported function `{export_name}` has invalid function index {fn_idx}"
        ));
    };
    let Some((params, results)) = func_types.get(type_idx as usize) else {
        return Err(format!(
            "exported function `{export_name}` references unknown type index {type_idx}"
        ));
    };
    let expected_params = [ValType::I32, ValType::I32, ValType::I32, ValType::I32];
    let expected_results = [ValType::I32];
    if params.as_slice() != expected_params || results.as_slice() != expected_results {
        return Err(format!(
            "export `{export_name}` has signature ({params:?}) -> ({results:?}); expected (i32, i32, i32, i32) -> i32"
        ));
    }
    Ok(())
}

fn validate_psiv_import(
    module: &str,
    name: &str,
    params: &[ValType],
    results: &[ValType],
) -> Result<(), String> {
    if module != PSIV_WASM_IMPORT_MODULE {
        return Err(format!(
            "import `{module}.{name}` is not in allowlisted namespace `{PSIV_WASM_IMPORT_MODULE}`"
        ));
    }
    let expected: (&[ValType], &[ValType]) = match name {
        "read_context_field" => (&[ValType::I32], &[ValType::I32]),
        "read_flag" | "read_var" => (&[ValType::I32, ValType::I32], &[ValType::I32]),
        _ => {
            return Err(format!(
                "unknown host import `{PSIV_WASM_IMPORT_MODULE}.{name}` (supported: read_context_field, read_flag, read_var)"
            ));
        }
    };
    if params != expected.0 || results != expected.1 {
        return Err(format!(
            "host import `{PSIV_WASM_IMPORT_MODULE}.{name}` has signature ({params:?}) -> ({results:?}); expected ({:?}) -> ({:?})",
            expected.0, expected.1
        ));
    }
    Ok(())
}
