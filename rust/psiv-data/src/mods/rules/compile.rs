//! Mount-time compilation, per-slot provenance, semantic conflict
//! classification, and atomic ownership validation for `rules/*.json`.

use super::wasm_compile::compile_wasm_providers;
use super::{
    CAP_SIM_BATTLE, CAP_SIM_SCRIPT, CompiledHook, CompiledProvider, CompiledRules, CompiledScript,
    DeclarativeCommand, DeclarativeHook, DeclarativeProvider, DeclarativeScript,
    DeclarativeScriptStep, HOOK_BATTLE_DAMAGE, HookPhaseWire, KNOWN_HOOKS, KNOWN_PROVIDERS,
    RuleEntryWire, RulesDocument, WasmProviderSpec, hook_signature, provider_signature,
    psiv_formula_catalog, psiv_rule_table_signatures, register_hook_signature,
    script_eval_var_signature,
};
use crate::mods::ModError;
use kit_diag::SourceMap;
use kit_diag::suggest::closest;
use kit_expr::{
    CompileLimits, CompiledRuleTable, HostRegistry, RuleEntry, RuleTableLimits, ValTy, compile,
};
use kit_pack::error::Seg;
use kit_pack::key::Key;
use kit_pack::provenance::Ledger;
use kit_pack::{Content, KitPackError, KitPackErrorKind, PackId, PackKind, SemanticClaim};
use std::collections::{BTreeMap, BTreeSet};

const MAX_SCRIPT_STEPS: usize = 256;
const MAX_SIGNAL_BYTES: usize = 128;

fn layer_from_mod_ix(mod_ix: Option<u32>) -> usize {
    mod_ix.map_or(0, |ix| ix as usize + 1)
}

fn slot_layer(ledger: Option<&Ledger>, doc: &str, field: &str, key: &str) -> usize {
    let Some(ledger) = ledger else {
        return 0;
    };
    let path = [
        Seg::Doc(doc.to_owned()),
        Seg::Field(field.to_owned()),
        Seg::Key(Key::str(key)),
    ];
    layer_from_mod_ix(ledger.last_writer_within(&path))
}

/// Enforces strict atomic ownership of a compound row (hook, provider, or
/// script) across all constituent fields so a later pack cannot partially patch
/// fields inside another pack's handler or script without taking full ownership.
fn atomic_row_layer(
    content: &Content,
    doc: &str,
    field: &str,
    key: &str,
    subfields: &[&str],
) -> Result<usize, ModError> {
    let Some(ledger) = content.ledger() else {
        return Ok(0);
    };
    let row_path = [
        Seg::Doc(doc.to_owned()),
        Seg::Field(field.to_owned()),
        Seg::Key(Key::str(key)),
    ];
    let mut owners = BTreeSet::new();
    for &sub in subfields {
        let mut p = row_path.to_vec();
        p.push(Seg::Field(sub.to_owned()));
        owners.insert(layer_from_mod_ix(ledger.last_writer(&p)));
    }
    owners.insert(layer_from_mod_ix(ledger.last_writer_within(&row_path)));
    if owners.len() > 1 {
        let mut iter = owners.iter().copied();
        let earlier = iter.next().unwrap_or(0);
        let later = owners.iter().copied().next_back().unwrap_or(earlier);
        let earlier_id = content.layer_id(earlier).map_or("root", PackId::as_str);
        let later_id = content.layer_id(later).map_or("mods", PackId::as_str);
        return Err(ModError::new(
            later_id,
            doc,
            format!(
                "split ownership on `{field}.{key}` between `{earlier_id}` and `{later_id}`; replace the entire entry atomically instead of patching individual fields"
            ),
        ));
    }
    Ok(owners.into_iter().next().unwrap_or(0))
}

/// Compiles and validates all mounted `rules/*.json` documents in `content`,
/// classifying semantic conflicts across packs and enforcing atomic ownership.
pub(in crate::mods) fn compile_mounted_rules(
    content: &Content,
    sources: &SourceMap,
    layer_caps: Vec<BTreeSet<String>>,
) -> Result<CompiledRules, ModError> {
    let layer_count = content.layer_count();
    let mut layer_packs = Vec::with_capacity(layer_count);
    for layer in 0..layer_count {
        let id = content
            .layer_id(layer)
            .ok_or_else(|| ModError::new("mods", "rules", "missing mounted layer id"))?
            .clone();
        layer_packs.push(id);
    }
    let mut layer_order_edges = Vec::new();
    for later in 1..layer_count {
        for earlier in 1..later {
            if content.is_ordered_after(later, earlier) {
                layer_order_edges.push((later, earlier));
            }
        }
    }

    let mut rules_docs: Vec<String> = content
        .doc_names()
        .filter(|(name, composed)| {
            *composed && name.starts_with("rules/") && name.ends_with(".json")
        })
        .map(|(name, _)| name.to_owned())
        .collect();
    rules_docs.sort();

    if rules_docs.is_empty() {
        return Ok(CompiledRules {
            layer_packs,
            layer_capabilities: layer_caps,
            layer_order_edges,
            ..CompiledRules::default()
        });
    }

    // Refuse any executable `rules/*.json` files shipped directly inside a
    // `PackKind::Base` root so retail/base roots running under
    // `SaveScope::Vanilla` can never silently execute mod rules.
    if let Some(root_pack) = content.packs.first()
        && root_pack.kind == PackKind::Base
    {
        for file in &root_pack.files {
            if file.target.as_str().starts_with("rules/") && file.target.as_str().ends_with(".json")
            {
                return Err(ModError::new(
                    root_pack.id.as_str(),
                    file.path.as_str(),
                    "base root packs (`kind: \"base\"`) cannot declare executable rules under `rules/`; move rules into an overlay, sandbox, or total_conversion pack",
                ));
            }
        }
    }

    let mut formula_entries: Vec<(String, String, usize, String)> = Vec::new();
    let mut table_entries: Vec<(String, Vec<RuleEntryWire>, usize, String)> = Vec::new();
    let mut script_entries: Vec<(String, DeclarativeScript, usize, String)> = Vec::new();
    let mut wasm_entries: Vec<(String, WasmProviderSpec, usize, String)> = Vec::new();
    let mut raw_hooks: Vec<(String, DeclarativeHook, usize, String)> = Vec::new();
    let mut raw_providers: Vec<(String, DeclarativeProvider, usize, String)> = Vec::new();

    let mut claims: Vec<SemanticClaim> = Vec::new();
    #[derive(Clone, Copy)]
    enum ClaimRef {
        Formula(usize),
        RuleTable(usize),
        Script(usize),
        WasmProvider(usize),
        HookDef,
        ProviderDef,
    }
    let mut claim_refs: Vec<ClaimRef> = Vec::new();

    for doc in &rules_docs {
        let parsed: RulesDocument = content
            .decode_as(doc)
            .map_err(|err| ModError::from_kit(&err, "mods", sources))?;

        for (slot, expr) in parsed.formulas {
            let layer = slot_layer(content.ledger(), doc, "formulas", &slot);
            let idx = formula_entries.len();
            claims.push(SemanticClaim::from_bytes(
                format!("formula:{slot}"),
                layer,
                format!("{doc}#formulas/{slot}"),
                expr.as_bytes(),
            ));
            claim_refs.push(ClaimRef::Formula(idx));
            formula_entries.push((slot, expr, layer, doc.clone()));
        }

        for (slot, entries) in parsed.rule_tables {
            let layer = slot_layer(content.ledger(), doc, "rule_tables", &slot);
            let canonical = serde_json::to_vec(&entries)
                .map_err(|err| ModError::new(layer_packs[layer].as_str(), doc, err.to_string()))?;
            let idx = table_entries.len();
            claims.push(SemanticClaim::from_bytes(
                format!("rule_table:{slot}"),
                layer,
                format!("{doc}#rule_tables/{slot}"),
                &canonical,
            ));
            claim_refs.push(ClaimRef::RuleTable(idx));
            table_entries.push((slot, entries, layer, doc.clone()));
        }

        for (id, script) in parsed.scripts {
            let layer = atomic_row_layer(content, doc, "scripts", &id, &["autostart", "steps"])?;
            let canonical = serde_json::to_vec(&script)
                .map_err(|err| ModError::new(layer_packs[layer].as_str(), doc, err.to_string()))?;
            let idx = script_entries.len();
            claims.push(SemanticClaim::from_bytes(
                format!("script:{id}"),
                layer,
                format!("{doc}#scripts/{id}"),
                &canonical,
            ));
            claim_refs.push(ClaimRef::Script(idx));
            script_entries.push((id, script, layer, doc.clone()));
        }

        for (slot, spec) in parsed.wasm_providers {
            let layer = atomic_row_layer(
                content,
                doc,
                "wasm_providers",
                &slot,
                &["module", "export", "call_fuel"],
            )?;
            let pack = &layer_packs[layer];
            if layer == 0
                && content
                    .packs
                    .first()
                    .is_some_and(|root| root.kind == PackKind::Base)
            {
                return Err(ModError::new(
                    pack.as_str(),
                    doc,
                    format!("base root packs cannot declare executable WASM provider `{slot}`"),
                ));
            }
            let canonical = serde_json::to_vec(&spec)
                .map_err(|err| ModError::new(pack.as_str(), doc, err.to_string()))?;
            let idx = wasm_entries.len();
            claims.push(SemanticClaim::from_bytes(
                format!("wasm_provider:{slot}"),
                layer,
                format!("{doc}#wasm_providers/{slot}"),
                &canonical,
            ));
            claim_refs.push(ClaimRef::WasmProvider(idx));
            wasm_entries.push((slot, spec, layer, doc.clone()));
        }

        for (id, hook) in parsed.hooks {
            let layer = atomic_row_layer(
                content,
                doc,
                "hooks",
                &id,
                &[
                    "hook",
                    "phase",
                    "priority",
                    "when",
                    "cancel",
                    "override_value",
                    "commands",
                ],
            )?;
            let pack = &layer_packs[layer];
            let canonical = serde_json::to_vec(&hook)
                .map_err(|err| ModError::new(pack.as_str(), doc, err.to_string()))?;
            claims.push(SemanticClaim::from_bytes(
                format!("hook_def:{pack}:{id}"),
                layer,
                format!("{doc}#hooks/{id}"),
                &canonical,
            ));
            claim_refs.push(ClaimRef::HookDef);
            raw_hooks.push((id, hook, layer, doc.clone()));
        }

        for (id, provider) in parsed.providers {
            let layer = atomic_row_layer(
                content,
                doc,
                "providers",
                &id,
                &["slot", "formula", "rules"],
            )?;
            let pack = &layer_packs[layer];
            let canonical = serde_json::to_vec(&provider)
                .map_err(|err| ModError::new(pack.as_str(), doc, err.to_string()))?;
            claims.push(SemanticClaim::from_bytes(
                format!("provider_def:{pack}:{id}"),
                layer,
                format!("{doc}#providers/{id}"),
                &canonical,
            ));
            claim_refs.push(ClaimRef::ProviderDef);
            raw_providers.push((id, provider, layer, doc.clone()));
        }
    }

    let resolution = content.classify_semantic_resources(&claims);
    if let Some(first) = resolution.errors.first() {
        return Err(semantic_error(first, &resolution.errors, sources));
    }

    let mut winning_formulas = BTreeMap::new();
    let mut formula_sources = BTreeMap::new();
    let mut winning_tables = BTreeMap::new();
    let mut rule_table_sources = BTreeMap::new();
    let mut winning_scripts = BTreeMap::new();
    let mut winning_wasm = BTreeMap::new();

    let require_cap = |layer: usize, doc: &str, cap: &str, what: &str| -> Result<(), ModError> {
        let has_cap = layer_caps.get(layer).is_some_and(|caps| caps.contains(cap));
        if !has_cap {
            return Err(ModError::new(
                layer_packs[layer].as_str(),
                doc,
                format!("{what} requires capability `{cap}` in `mod.json`"),
            ));
        }
        Ok(())
    };

    for winner in resolution.winners.values() {
        match claim_refs[winner.claim_index] {
            ClaimRef::Formula(idx) => {
                let (slot, expr, layer, doc) = &formula_entries[idx];
                if slot.starts_with("battle.") {
                    require_cap(
                        *layer,
                        doc,
                        CAP_SIM_BATTLE,
                        &format!("battle formula override `{slot}`"),
                    )?;
                }
                winning_formulas.insert(slot.clone(), expr.clone());
                formula_sources.insert(slot.clone(), (layer_packs[*layer].clone(), doc.clone()));
            }
            ClaimRef::RuleTable(idx) => {
                let (slot, entries, layer, doc) = &table_entries[idx];
                if slot.starts_with("battle.") {
                    require_cap(
                        *layer,
                        doc,
                        CAP_SIM_BATTLE,
                        &format!("battle rule table `{slot}`"),
                    )?;
                }
                winning_tables.insert(slot.clone(), (entries.clone(), *layer, doc.clone()));
                rule_table_sources.insert(slot.clone(), (layer_packs[*layer].clone(), doc.clone()));
            }
            ClaimRef::Script(idx) => {
                let (id, script, layer, doc) = &script_entries[idx];
                if script.autostart {
                    require_cap(
                        *layer,
                        doc,
                        CAP_SIM_SCRIPT,
                        &format!("autostart script `{id}`"),
                    )?;
                }
                winning_scripts.insert(id.clone(), (script.clone(), *layer, doc.clone()));
            }
            ClaimRef::WasmProvider(idx) => {
                let (slot, spec, layer, doc) = &wasm_entries[idx];
                winning_wasm.insert(slot.clone(), (spec.clone(), *layer, doc.clone()));
            }
            ClaimRef::HookDef | ClaimRef::ProviderDef => {}
        }
    }

    let compile_limits = CompileLimits::default();
    let table_limits = RuleTableLimits::default();
    let hosts = HostRegistry::new();

    let formulas = psiv_formula_catalog()
        .compile_overrides(&winning_formulas, &compile_limits)
        .map_err(|errs| {
            let first = &errs[0];
            let (pack_id, doc) = formula_sources
                .get(first.slot())
                .map_or(("mods", "rules"), |(p, d)| (p.as_str(), d.as_str()));
            let detail = errs
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            ModError::new(pack_id, doc, detail)
        })?;

    let table_sigs = psiv_rule_table_signatures();
    let mut rule_tables = BTreeMap::new();
    for (slot, (wire_entries, layer, doc)) in winning_tables {
        let pack_id = layer_packs[layer].as_str();
        let Some(sig) = table_sigs.get(slot.as_str()) else {
            let hint = closest(&slot, table_sigs.keys().copied())
                .map(|s| format!(" (did you mean `{s}`?)"))
                .unwrap_or_default();
            return Err(ModError::new(
                pack_id,
                doc,
                format!("unknown rule table slot `{slot}`{hint}"),
            ));
        };
        let kit_entries: Vec<RuleEntry> = wire_entries
            .iter()
            .map(RuleEntryWire::to_kit_entry)
            .collect();
        let compiled =
            CompiledRuleTable::compile_with_limits(&kit_entries, sig, &hosts, &table_limits)
                .map_err(|errs| {
                    let detail = errs
                        .iter()
                        .map(|e| format!("rule table `{slot}`: {e}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    ModError::new(pack_id, &doc, detail)
                })?;
        rule_tables.insert(slot, compiled);
    }

    let hooks = compile_hooks(
        content,
        &layer_packs,
        &layer_caps,
        raw_hooks,
        &compile_limits,
        &hosts,
    )?;
    let providers = compile_providers(
        content,
        &layer_packs,
        &layer_caps,
        raw_providers,
        &compile_limits,
        &table_limits,
        &hosts,
    )?;
    let wasm_providers = compile_wasm_providers(
        content,
        &layer_packs,
        &layer_caps,
        &layer_order_edges,
        winning_wasm,
        &providers,
    )?;
    let scripts = compile_scripts(&layer_packs, winning_scripts, &compile_limits, &hosts)?;

    Ok(CompiledRules {
        layer_packs,
        layer_capabilities: layer_caps,
        layer_order_edges,
        formulas,
        formula_sources,
        rule_tables,
        rule_table_sources,
        hooks,
        providers,
        wasm_providers,
        scripts,
    })
}

fn compile_hooks(
    content: &Content,
    layer_packs: &[PackId],
    layer_caps: &[BTreeSet<String>],
    raw_hooks: Vec<(String, DeclarativeHook, usize, String)>,
    limits: &CompileLimits,
    hosts: &HostRegistry,
) -> Result<Vec<CompiledHook>, ModError> {
    let mut compiled = Vec::with_capacity(raw_hooks.len());
    let mut replace_by_hook: BTreeMap<String, Vec<(usize, String, String)>> = BTreeMap::new();

    for (handler_id, hook, layer, doc) in raw_hooks {
        let pack = &layer_packs[layer];
        if handler_id.is_empty() || handler_id.len() > 128 {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!("hook handler id `{handler_id}` must be 1..=128 bytes"),
            ));
        }
        let Some(event_sig) = hook_signature(&hook.hook, ValTy::Bool) else {
            let hint = closest(&hook.hook, KNOWN_HOOKS.iter().copied())
                .map(|s| format!(" (did you mean `{s}`?)"))
                .unwrap_or_default();
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "hook `{handler_id}` targets unknown hook point `{}`{hint}",
                    hook.hook
                ),
            ));
        };
        let when_sig = if hook.phase == HookPhaseWire::Register {
            register_hook_signature()
        } else {
            event_sig
        };
        if hook.cancel && hook.phase != HookPhaseWire::Before {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "hook `{handler_id}` sets `cancel: true`, which is only permitted in `before` phase"
                ),
            ));
        }
        if hook.phase == HookPhaseWire::Replace && hook.hook != HOOK_BATTLE_DAMAGE {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "hook `{handler_id}` uses `replace` phase on `{}`, which is only supported on `{HOOK_BATTLE_DAMAGE}`",
                    hook.hook
                ),
            ));
        }
        if hook.hook.starts_with("battle.")
            && (hook.cancel
                || hook.override_value.is_some()
                || hook.phase == HookPhaseWire::Replace)
            && !layer_caps
                .get(layer)
                .is_some_and(|c| c.contains(CAP_SIM_BATTLE))
        {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "battle hook `{handler_id}` overriding or cancelling `{}` requires capability `{CAP_SIM_BATTLE}` in `mod.json`",
                    hook.hook
                ),
            ));
        }
        if hook.phase == HookPhaseWire::Observe && !hook.commands.is_empty() {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "hook `{handler_id}` is in `observe` phase and cannot emit mutating commands"
                ),
            ));
        }
        let when = match &hook.when {
            Some(src) => Some(compile(src, &when_sig, hosts, limits).map_err(|err| {
                ModError::new(
                    pack.as_str(),
                    &doc,
                    format!("hook `{handler_id}` `when` expression: {err}"),
                )
            })?),
            None => None,
        };
        let override_value = match &hook.override_value {
            Some(src) => {
                if hook.hook != HOOK_BATTLE_DAMAGE
                    || !matches!(hook.phase, HookPhaseWire::Before | HookPhaseWire::Replace)
                {
                    return Err(ModError::new(
                        pack.as_str(),
                        &doc,
                        format!(
                            "hook `{handler_id}` `override_value` is only supported on `{HOOK_BATTLE_DAMAGE}` in `before` or `replace` phase"
                        ),
                    ));
                }
                let sig = hook_signature(&hook.hook, ValTy::Int).expect("battle.damage");
                Some(compile(src, &sig, hosts, limits).map_err(|err| {
                    ModError::new(
                        pack.as_str(),
                        &doc,
                        format!("hook `{handler_id}` `override_value` expression: {err}"),
                    )
                })?)
            }
            None => None,
        };
        for cmd in &hook.commands {
            validate_declarative_command(cmd, pack.as_str(), &doc, &handler_id)?;
        }
        if hook.phase == HookPhaseWire::Replace {
            replace_by_hook.entry(hook.hook.clone()).or_default().push((
                layer,
                handler_id.clone(),
                doc.clone(),
            ));
        }
        compiled.push(CompiledHook {
            layer,
            pack: pack.clone(),
            handler_id,
            source_doc: doc,
            hook: hook.hook,
            phase: hook.phase,
            priority: hook.priority,
            when,
            cancel: hook.cancel,
            override_value,
            commands: hook.commands,
        });
    }

    for (hook_name, mut claims) in replace_by_hook {
        claims.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for pair in claims.windows(2) {
            let (l1, h1, _) = &pair[0];
            let (l2, h2, doc2) = &pair[1];
            let p1 = layer_packs[*l1].as_str();
            let p2 = layer_packs[*l2].as_str();
            if l1 == l2 {
                return Err(ModError::new(
                    p2,
                    doc2,
                    format!(
                        "pack `{p2}` registers duplicate `replace` hook on `{hook_name}` (`{h1}` and `{h2}`)"
                    ),
                ));
            }
            if *l1 > 0 && !content.is_ordered_after(*l2, *l1) {
                return Err(ModError::new(
                    p2,
                    doc2,
                    format!(
                        "unordered `replace` hook conflict on `{hook_name}` between `{p1}` (`{h1}`) and `{p2}` (`{h2}`); declare `requires`, `load_after`, or `load_before` to order them"
                    ),
                ));
            }
        }
    }

    Ok(compiled)
}

fn compile_providers(
    content: &Content,
    layer_packs: &[PackId],
    layer_caps: &[BTreeSet<String>],
    raw_providers: Vec<(String, DeclarativeProvider, usize, String)>,
    limits: &CompileLimits,
    table_limits: &RuleTableLimits,
    hosts: &HostRegistry,
) -> Result<Vec<CompiledProvider>, ModError> {
    let mut compiled = Vec::with_capacity(raw_providers.len());
    let mut by_slot: BTreeMap<String, Vec<(usize, String, String)>> = BTreeMap::new();

    for (provider_id, prov, layer, doc) in raw_providers {
        let pack = &layer_packs[layer];
        if provider_id.is_empty() || provider_id.len() > 128 {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!("provider id `{provider_id}` must be 1..=128 bytes"),
            ));
        }
        let Some(sig) = provider_signature(&prov.slot) else {
            let hint = closest(&prov.slot, KNOWN_PROVIDERS.iter().copied())
                .map(|s| format!(" (did you mean `{s}`?)"))
                .unwrap_or_default();
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "provider `{provider_id}` targets unknown slot `{}`{hint}",
                    prov.slot
                ),
            ));
        };
        if prov.slot.starts_with("battle.")
            && !layer_caps
                .get(layer)
                .is_some_and(|c| c.contains(CAP_SIM_BATTLE))
        {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "battle provider `{provider_id}` for slot `{}` requires capability `{CAP_SIM_BATTLE}` in `mod.json`",
                    prov.slot
                ),
            ));
        }
        if prov.formula.is_none() && prov.rules.is_empty() {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "provider `{provider_id}` for slot `{}` must define `formula` or `rules`",
                    prov.slot
                ),
            ));
        }
        let formula = match &prov.formula {
            Some(src) => Some(compile(src, &sig, hosts, limits).map_err(|err| {
                ModError::new(
                    pack.as_str(),
                    &doc,
                    format!("provider `{provider_id}` formula: {err}"),
                )
            })?),
            None => None,
        };
        let rule_table = if prov.rules.is_empty() {
            None
        } else {
            let entries: Vec<RuleEntry> =
                prov.rules.iter().map(RuleEntryWire::to_kit_entry).collect();
            Some(
                CompiledRuleTable::compile_with_limits(&entries, &sig, hosts, table_limits)
                    .map_err(|errs| {
                        let detail = errs
                            .iter()
                            .map(|e| format!("provider `{provider_id}` rules: {e}"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        ModError::new(pack.as_str(), &doc, detail)
                    })?,
            )
        };
        by_slot.entry(prov.slot.clone()).or_default().push((
            layer,
            provider_id.clone(),
            doc.clone(),
        ));
        compiled.push(CompiledProvider {
            layer,
            pack: pack.clone(),
            provider_id,
            source_doc: doc,
            slot: prov.slot,
            formula,
            rule_table,
        });
    }

    for (slot, mut claims) in by_slot {
        claims.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for pair in claims.windows(2) {
            let (l1, id1, _) = &pair[0];
            let (l2, id2, doc2) = &pair[1];
            let p1 = layer_packs[*l1].as_str();
            let p2 = layer_packs[*l2].as_str();
            if l1 == l2 {
                return Err(ModError::new(
                    p2,
                    doc2,
                    format!(
                        "pack `{p2}` registers duplicate provider on slot `{slot}` (`{id1}` and `{id2}`)"
                    ),
                ));
            }
            if *l1 > 0 && !content.is_ordered_after(*l2, *l1) {
                return Err(ModError::new(
                    p2,
                    doc2,
                    format!(
                        "unordered provider conflict on slot `{slot}` between `{p1}` (`{id1}`) and `{p2}` (`{id2}`); declare `requires`, `load_after`, or `load_before` to order them"
                    ),
                ));
            }
        }
    }

    Ok(compiled)
}

fn compile_scripts(
    layer_packs: &[PackId],
    winning_scripts: BTreeMap<String, (DeclarativeScript, usize, String)>,
    limits: &CompileLimits,
    hosts: &HostRegistry,
) -> Result<BTreeMap<String, CompiledScript>, ModError> {
    let eval_sig = script_eval_var_signature();
    let mut out = BTreeMap::new();
    for (script_id, (script, layer, doc)) in winning_scripts {
        let pack = &layer_packs[layer];
        if script.steps.is_empty() || script.steps.len() > MAX_SCRIPT_STEPS {
            return Err(ModError::new(
                pack.as_str(),
                &doc,
                format!(
                    "script `{script_id}` must have 1..={MAX_SCRIPT_STEPS} steps (got {})",
                    script.steps.len()
                ),
            ));
        }
        let mut step_exprs = BTreeMap::new();
        for (idx, step) in script.steps.iter().enumerate() {
            match step {
                DeclarativeScriptStep::WaitFrames { frames } => {
                    if *frames == 0 {
                        return Err(ModError::new(
                            pack.as_str(),
                            &doc,
                            format!("script `{script_id}` step #{idx}: wait_frames must be >= 1"),
                        ));
                    }
                }
                DeclarativeScriptStep::WaitSignal { signal }
                | DeclarativeScriptStep::EmitSignal { signal, .. } => {
                    if signal.is_empty() || signal.len() > MAX_SIGNAL_BYTES {
                        return Err(ModError::new(
                            pack.as_str(),
                            &doc,
                            format!(
                                "script `{script_id}` step #{idx}: signal name must be 1..={MAX_SIGNAL_BYTES} bytes"
                            ),
                        ));
                    }
                }
                DeclarativeScriptStep::SetFlag { key, .. }
                | DeclarativeScriptStep::SetVar { key, .. }
                | DeclarativeScriptStep::AddVar { key, .. } => {
                    kit_state::validate_state_key(key).map_err(|err| {
                        ModError::new(
                            pack.as_str(),
                            &doc,
                            format!("script `{script_id}` step #{idx}: invalid key `{key}`: {err}"),
                        )
                    })?;
                }
                DeclarativeScriptStep::EvalSetVar { key, expr } => {
                    kit_state::validate_state_key(key).map_err(|err| {
                        ModError::new(
                            pack.as_str(),
                            &doc,
                            format!("script `{script_id}` step #{idx}: invalid key `{key}`: {err}"),
                        )
                    })?;
                    let prog = compile(expr, &eval_sig, hosts, limits).map_err(|err| {
                        ModError::new(
                            pack.as_str(),
                            &doc,
                            format!("script `{script_id}` step #{idx} `expr`: {err}"),
                        )
                    })?;
                    step_exprs.insert(idx, prog);
                }
                DeclarativeScriptStep::GrantMeseta { .. } => {}
            }
        }
        out.insert(
            script_id.clone(),
            CompiledScript {
                layer,
                pack: pack.clone(),
                script_id,
                source_doc: doc,
                autostart: script.autostart,
                steps: script.steps,
                step_exprs,
            },
        );
    }
    Ok(out)
}

fn validate_declarative_command(
    cmd: &DeclarativeCommand,
    pack_id: &str,
    doc: &str,
    handler_id: &str,
) -> Result<(), ModError> {
    match cmd {
        DeclarativeCommand::SetFlag { key, .. }
        | DeclarativeCommand::SetVar { key, .. }
        | DeclarativeCommand::AddVar { key, .. } => kit_state::validate_state_key(key)
            .map(|_| ())
            .map_err(|err| {
                ModError::new(
                    pack_id,
                    doc,
                    format!("hook `{handler_id}` command key `{key}`: {err}"),
                )
            }),
        DeclarativeCommand::EmitSignal { signal, .. } => {
            if signal.is_empty() || signal.len() > MAX_SIGNAL_BYTES {
                return Err(ModError::new(
                    pack_id,
                    doc,
                    format!("hook `{handler_id}` signal name must be 1..={MAX_SIGNAL_BYTES} bytes"),
                ));
            }
            Ok(())
        }
        DeclarativeCommand::SpawnScript { script } => {
            if script.is_empty() || script.len() > 128 {
                return Err(ModError::new(
                    pack_id,
                    doc,
                    format!("hook `{handler_id}` script name `{script}` must be 1..=128 bytes"),
                ));
            }
            Ok(())
        }
        DeclarativeCommand::GrantMeseta { .. } => Ok(()),
    }
}

fn semantic_error(first: &KitPackError, all: &[KitPackError], sources: &SourceMap) -> ModError {
    let (mod_id, file) = match first.kind.as_ref() {
        KitPackErrorKind::SemanticConflict(c) => (c.later.as_str(), c.later_source.as_str()),
        KitPackErrorKind::SemanticDuplicate(d) => (d.pack.as_str(), d.later_source.as_str()),
        _ => {
            let base = ModError::from_kit(first, "mods", sources);
            if all.len() == 1 {
                return base;
            }
            let report = kit_pack::Report {
                errors: all.to_vec(),
            };
            return ModError::new(base.mod_id, base.file, report.render(sources).trim_end());
        }
    };
    let detail = if all.len() == 1 {
        first.to_string()
    } else {
        all.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    };
    ModError::new(mod_id, file, detail)
}
