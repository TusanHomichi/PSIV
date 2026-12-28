//! Sandboxed per-call `kit-wasm` provider execution with capability-gated
//! `"psiv"` host ABI, own-pack state isolation, fail-closed trap poisoning, and
//! direct retail fallback.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use kit_runtime::CapabilitySet;
use kit_wasm::{HostCaller, HostLinker, WasmHostTrap, WasmInstance, WasmLimits};
use psiv_core::ModState;
use psiv_data::mods::{
    CAP_WASM_BATTLE, CompiledWasmProvider, PSIV_WASM_IMPORT_MODULE, psiv_wasm_engine,
};

use super::commands::push_dedup_diagnostic;

/// Outcome of evaluating a replaceable subsystem provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderEvalOutcome {
    /// No provider is registered for this slot.
    Absent,
    /// Provider succeeded and returned this deterministic integer value.
    Value(i64),
    /// Provider trapped, exhausted fuel, or is poisoned in this runtime: caller
    /// MUST fall back directly to untouched retail math (never falling through
    /// to a competing mod's formula or rule table).
    Faulted,
}

/// Per-call read-only context passed into a freshly instantiated WASM provider.
pub(super) struct WasmCallState {
    context_fields: [i32; 6],
    field_count: usize,
    mod_state: ModState,
}

impl WasmCallState {
    pub(super) fn new(fields: &[i32], mod_state: ModState) -> Self {
        let mut context_fields = [0i32; 6];
        let field_count = fields.len().min(context_fields.len());
        context_fields[..field_count].copy_from_slice(&fields[..field_count]);
        Self {
            context_fields,
            field_count,
            mod_state,
        }
    }
}

/// Shared `"psiv"` host linker with mandatory `step_cost >= 1` fuel accounting,
/// `CAP_WASM_BATTLE` capability checks, and own-pack namespace isolation on
/// `read_flag` / `read_var`.
fn psiv_wasm_linker() -> &'static HostLinker<WasmCallState> {
    static LINKER: OnceLock<HostLinker<WasmCallState>> = OnceLock::new();
    LINKER.get_or_init(|| {
        let engine = psiv_wasm_engine();
        let mut linker = HostLinker::new(engine);
        linker
            .func_wrap_capable(
                PSIV_WASM_IMPORT_MODULE,
                "read_context_field",
                CAP_WASM_BATTLE,
                4,
                |caller: HostCaller<'_, WasmCallState>,
                 field_id: i32|
                 -> Result<i32, WasmHostTrap> {
                    let Ok(idx) = usize::try_from(field_id) else {
                        return Ok(0);
                    };
                    let state = caller.user();
                    if idx < state.field_count {
                        Ok(state.context_fields[idx])
                    } else {
                        Ok(0)
                    }
                },
            )
            .expect("register psiv.read_context_field");
        linker
            .func_wrap_capable(
                PSIV_WASM_IMPORT_MODULE,
                "read_flag",
                CAP_WASM_BATTLE,
                10,
                |mut caller: HostCaller<'_, WasmCallState>,
                 ptr: i32,
                 len: i32|
                 -> Result<i32, WasmHostTrap> {
                    let key = read_scoped_state_key(&mut caller, ptr, len)?;
                    Ok(i32::from(caller.user().mod_state.flag(&key)))
                },
            )
            .expect("register psiv.read_flag");
        linker
            .func_wrap_capable(
                PSIV_WASM_IMPORT_MODULE,
                "read_var",
                CAP_WASM_BATTLE,
                10,
                |mut caller: HostCaller<'_, WasmCallState>,
                 ptr: i32,
                 len: i32|
                 -> Result<i32, WasmHostTrap> {
                    let key = read_scoped_state_key(&mut caller, ptr, len)?;
                    let val = caller.user().mod_state.var(&key);
                    Ok(val.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
                },
            )
            .expect("register psiv.read_var");
        linker
    })
}

/// Reads a UTF-8 state key from guest linear memory `"memory"` and enforces
/// strict own-pack namespace isolation using the authoritative caller owner.
///
/// Accepts either bare `<name>` (scoped to `<owner>:<name>`) or `<owner>:<name>`.
/// Any key naming another pack (`<other_pack>:<name>`) traps with
/// [`WasmHostTrap::MissingCapability`].
fn read_scoped_state_key(
    caller: &mut HostCaller<'_, WasmCallState>,
    ptr: i32,
    len: i32,
) -> Result<String, WasmHostTrap> {
    let ptr_u32 = u32::try_from(ptr).map_err(|_| WasmHostTrap::MemoryOutOfBounds {
        ptr: 0,
        len: 0,
        memory_len: 0,
    })?;
    let len_u32 = u32::try_from(len).map_err(|_| WasmHostTrap::MemoryOutOfBounds {
        ptr: ptr_u32,
        len: 0,
        memory_len: 0,
    })?;
    let raw = caller.read_utf8("memory", ptr_u32, len_u32)?;
    let owner = caller.owner().as_str();
    let full = if let Some((ns, _rest)) = raw.split_once(':') {
        if ns != owner {
            return Err(WasmHostTrap::MissingCapability {
                pack: caller.owner().clone(),
                capability: format!("read foreign state namespace `{ns}`"),
            });
        }
        raw
    } else {
        format!("{owner}:{raw}")
    };
    kit_state::validate_state_key(&full)
        .map_err(|err| WasmHostTrap::Message(format!("invalid state key `{full}`: {err}")))?;
    Ok(full)
}

/// Evaluates `provider` using a fresh per-call [`WasmInstance`] instantiated
/// from the immutable staging-compiled [`kit_wasm::CompiledModule`].
///
/// On any trap, fuel exhaustion, or host policy violation, marks
/// `provider.provider_id` poisoned inside `poisoned`, records a bounded
/// deduplicated diagnostic in `diagnostics`, and returns
/// [`ProviderEvalOutcome::Faulted`].
pub(super) fn invoke_wasm_provider(
    provider: &CompiledWasmProvider,
    granted: &CapabilitySet,
    args: (i32, i32, i32, i32),
    context_fields: &[i32],
    mod_state: &ModState,
    poisoned: &mut BTreeSet<String>,
    diagnostics: &mut Vec<String>,
) -> ProviderEvalOutcome {
    if poisoned.contains(&provider.provider_id) {
        return ProviderEvalOutcome::Faulted;
    }

    let limits = WasmLimits {
        call_fuel: provider.call_fuel,
        ..WasmLimits::default()
    };
    let call_state = WasmCallState::new(context_fields, mod_state.clone());
    let mut instance = match WasmInstance::instantiate(
        psiv_wasm_engine(),
        &provider.module,
        psiv_wasm_linker(),
        granted.clone(),
        limits,
        call_state,
    ) {
        Ok(inst) => inst,
        Err(err) => {
            poisoned.insert(provider.provider_id.clone());
            push_dedup_diagnostic(
                diagnostics,
                format!(
                    "WASM provider `{}` (`{}` in pack `{}`) instantiation failed ({err}); falling back to retail default",
                    provider.slot, provider.module_path, provider.pack
                ),
            );
            return ProviderEvalOutcome::Faulted;
        }
    };

    match instance.call::<(i32, i32, i32, i32), i32>(&provider.export, args) {
        Ok(outcome) => ProviderEvalOutcome::Value(i64::from(outcome.value)),
        Err(err) => {
            poisoned.insert(provider.provider_id.clone());
            push_dedup_diagnostic(
                diagnostics,
                format!(
                    "WASM provider `{}` (`{}` in pack `{}`) faulted ({err}); poisoned for this session and falling back to retail default",
                    provider.slot, provider.module_path, provider.pack
                ),
            );
            ProviderEvalOutcome::Faulted
        }
    }
}
