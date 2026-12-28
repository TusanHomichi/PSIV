//! `psiv-pack mod <init|diff|check|map-export|map-import|schema>` subcommands (#118, #789, #790).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use psiv_data::mods::{
    DiffOptions, ModError, PackId, PackKind, PsivExt, PsivManifest, Selection,
    audit_mod_shareability, check_mod_schemas, diff_packs, load_paths, parse_manifest,
    write_mod_schemas,
};
use psiv_data::scaffold::{ModScaffoldOptions, ScaffoldTemplate, scaffold_mod_dir};
use psiv_data::tiled::{
    TiledMap, export_pack_map_to_tmj, import_tmj_to_patch, write_imported_map_patch,
};
use psiv_pack::PackError;
use psiv_pack::mods_report::{
    PsivModInspectReport, PsivModValidateReport, PsivScaffoldReport, inspect_stack,
    scaffold_starter_mod, validate_stack,
};

pub const MOD_USAGE: &str = "\
usage:
  psiv-pack mod init <out-dir> --id <id> [--name <name>] [--version <ver>] [--author <author>]... [--description <desc>] [--requires <id>]... [--load-after <id>]... [--total-conversion] [--entry-map <u16>] [--entry-spawn <u16>] [--suppress-retail-triggers] [--template <empty|example|story>] [--example] [--schemas-dir <path>]
  psiv-pack mod diff <base-pack> <edited-pack> <out-dir> [--id <id>] [--name <name>] [--version <ver>] [--allow-derived]
  psiv-pack mod check <base-pack> <mod-dir>... [--strict]
  psiv-pack mod test <base-pack> <mod-dir>... [--strict]
  psiv-pack mod inspect --root <base-pack> [--pack <mod-dir>]... [--mods-dir <dir>] [--json]
  psiv-pack mod validate --root <base-pack> [--pack <mod-dir>]... [--mods-dir <dir>] [--strict] [--json]
  psiv-pack mod scaffold <out-dir> --id <id> [--name <name>] [--kind <overlay|total_conversion>] [--base <id>] [--schemas <rel-path>] [--json]
  psiv-pack mod map-export <base-pack> <map-id-or-stem> <out.tmj>
  psiv-pack mod map-import <base-pack> <in.tmj> <mod-dir>
  psiv-pack mod schema <out-dir> [--check]";

pub fn run_mod(args: &[String]) -> Result<ExitCode, PackError> {
    let want_json = args.iter().any(|a| a == "--json");
    let emit_json_usage = |msg: String| -> Result<ExitCode, PackError> {
        let payload = serde_json::json!({ "ok": false, "error": msg });
        let text = serde_json::to_string_pretty(&payload)
            .map_err(|e| PackError(format!("serialize JSON error: {e}")))?;
        println!("{text}");
        Ok(ExitCode::from(2))
    };
    let Some((sub, rest)) = args.split_first() else {
        return Err(PackError(MOD_USAGE.into()));
    };
    match sub.as_str() {
        "init" => run_init(rest).map(|()| ExitCode::SUCCESS),
        "diff" => run_diff(rest).map(|()| ExitCode::SUCCESS),
        "check" => run_check(rest).map(|()| ExitCode::SUCCESS),
        "test" => run_test(rest).map(|()| ExitCode::SUCCESS),
        "inspect" => run_inspect(rest),
        "validate" => run_validate(rest),
        "scaffold" => run_scaffold(rest),
        "map-export" => run_map_export(rest).map(|()| ExitCode::SUCCESS),
        "map-import" => run_map_import(rest).map(|()| ExitCode::SUCCESS),
        "schema" => run_schema(rest).map(|()| ExitCode::SUCCESS),
        other if want_json => {
            let msg = if other == "--json" {
                "missing `psiv-pack mod` subcommand".to_owned()
            } else {
                format!("unknown `psiv-pack mod` subcommand `{other}`")
            };
            emit_json_usage(msg)
        }
        _ => Err(PackError(MOD_USAGE.into())),
    }
}

struct ManifestFlags {
    id: Option<String>,
    name: Option<String>,
    version: String,
    authors: Vec<String>,
    description: Option<String>,
    requires: Vec<String>,
    load_after: Vec<String>,
    total_conversion: bool,
    entry_map: Option<u16>,
    entry_spawn: Option<u16>,
    suppress_retail_triggers: bool,
    template: ScaffoldTemplate,
    schemas_dir: Option<PathBuf>,
    allow_derived: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlagMode {
    Init,
    Diff,
}

fn parse_u16_flag(flag: &str, raw: &str) -> Result<u16, PackError> {
    let trimmed = raw.trim();
    let parsed = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u16::from_str_radix(hex, 16)
    } else {
        trimmed.parse::<u16>()
    };
    parsed.map_err(|e| PackError(format!("invalid --{flag} {raw:?}: {e}")))
}

fn parse_manifest_flags(
    args: &[String],
    mode: FlagMode,
) -> Result<(Vec<String>, ManifestFlags), PackError> {
    let mut positional = Vec::new();
    let mut flags = ManifestFlags {
        id: None,
        name: None,
        version: "1.0.0".to_owned(),
        authors: Vec::new(),
        description: None,
        requires: Vec::new(),
        load_after: Vec::new(),
        total_conversion: false,
        entry_map: None,
        entry_spawn: None,
        suppress_retail_triggers: false,
        template: ScaffoldTemplate::Empty,
        schemas_dir: None,
        allow_derived: false,
    };
    let mut i = 0;
    let mut flags_end = false;
    while i < args.len() {
        let arg = args[i].as_str();
        if !flags_end && arg == "--" {
            flags_end = true;
            i += 1;
            continue;
        }
        if !flags_end && let Some(flag) = arg.strip_prefix("--") {
            match flag {
                "allow-derived" => {
                    if mode != FlagMode::Diff {
                        return Err(PackError(format!("unknown flag --{flag}\n{MOD_USAGE}")));
                    }
                    flags.allow_derived = true;
                    i += 1;
                    continue;
                }
                "total-conversion" => {
                    if mode != FlagMode::Init {
                        return Err(PackError(format!("unknown flag --{flag}\n{MOD_USAGE}")));
                    }
                    flags.total_conversion = true;
                    i += 1;
                    continue;
                }
                "example" => {
                    if mode != FlagMode::Init {
                        return Err(PackError(format!("unknown flag --{flag}\n{MOD_USAGE}")));
                    }
                    flags.template = ScaffoldTemplate::Example;
                    i += 1;
                    continue;
                }
                "suppress-retail-triggers" => {
                    if mode != FlagMode::Init {
                        return Err(PackError(format!("unknown flag --{flag}\n{MOD_USAGE}")));
                    }
                    flags.suppress_retail_triggers = true;
                    i += 1;
                    continue;
                }
                "requires" | "load-after" | "entry-map" | "entry-spawn" | "schemas-dir"
                | "template"
                    if mode != FlagMode::Init =>
                {
                    return Err(PackError(format!("unknown flag --{flag}\n{MOD_USAGE}")));
                }
                "id" | "name" | "version" | "author" | "description" | "requires"
                | "load-after" | "entry-map" | "entry-spawn" | "schemas-dir" | "template" => {}
                // Pre-kit flags name their replacement.
                "order" => {
                    return Err(PackError(
                        "unknown flag --order: say which mods load first with `--load-after <id>`"
                            .into(),
                    ));
                }
                "dependency" => {
                    return Err(PackError(
                        "unknown flag --dependency: name a required mod with `--requires <id>`"
                            .into(),
                    ));
                }
                _ => {
                    return Err(PackError(format!("unknown flag --{flag}\n{MOD_USAGE}")));
                }
            }
            // A value is never the next flag; a negative number (`-10`)
            // starts with one dash and is a value.
            let Some(val) = args.get(i + 1).filter(|val| !val.starts_with("--")) else {
                return Err(PackError(format!("missing value for --{flag}")));
            };
            match flag {
                "id" => flags.id = Some(val.clone()),
                "name" => flags.name = Some(val.clone()),
                "version" => flags.version = val.clone(),
                "author" => flags.authors.push(val.clone()),
                "description" => flags.description = Some(val.clone()),
                "requires" => flags.requires.push(val.clone()),
                "load-after" => flags.load_after.push(val.clone()),
                "entry-map" => flags.entry_map = Some(parse_u16_flag(flag, val)?),
                "entry-spawn" => flags.entry_spawn = Some(parse_u16_flag(flag, val)?),
                "schemas-dir" => flags.schemas_dir = Some(PathBuf::from(val)),
                "template" => {
                    flags.template = match val.as_str() {
                        "empty" => ScaffoldTemplate::Empty,
                        "example" => ScaffoldTemplate::Example,
                        "story" => ScaffoldTemplate::Story,
                        other => {
                            return Err(PackError(format!(
                                "invalid --template {other:?}: expected `empty`, `example`, or `story`"
                            )));
                        }
                    };
                }
                _ => unreachable!(),
            }
            i += 2;
        } else {
            positional.push(arg.to_owned());
            i += 1;
        }
    }
    Ok((positional, flags))
}

/// The `mod.json` the flags describe, decoded exactly as discovery will.
fn build_manifest(flags: &ManifestFlags, default_id: &Path) -> Result<PsivManifest, PackError> {
    let id = match &flags.id {
        Some(id) => id.clone(),
        None => default_id
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| PackError("pass --id <mod-id>".into()))?,
    };
    let kind = if flags.total_conversion {
        PackKind::TotalConversion
    } else {
        PackKind::Overlay
    };
    let name = flags.name.clone().unwrap_or_else(|| id.clone());
    let game = PsivExt::new(flags.entry_map, flags.entry_spawn)
        .map_err(|e| PackError(e.to_owned()))?
        .with_suppress_retail_triggers(flags.suppress_retail_triggers);
    let mut manifest = PsivManifest::try_new(&id, name, &flags.version, kind)
        .map_err(|e| {
            PackError(format!(
                "invalid manifest metadata (--id `{id}`, --version `{}`): {e}",
                flags.version
            ))
        })?
        .with_authors(flags.authors.clone())
        .with_optional_description(flags.description.clone())
        .with_game(game);
    for dep in &flags.requires {
        let dep_id =
            PackId::new(dep).map_err(|e| PackError(format!("invalid --requires `{dep}`: {e}")))?;
        manifest = manifest.with_requires(dep_id, Default::default());
    }
    for after in &flags.load_after {
        let after_id = PackId::new(after)
            .map_err(|e| PackError(format!("invalid --load-after `{after}`: {e}")))?;
        manifest = manifest.with_load_after(after_id);
    }
    let value = manifest
        .to_value_compact_game()
        .map_err(|e| PackError(e.to_string()))?;
    parse_manifest(&value).map_err(|e| PackError(e.to_string()))
}

fn run_init(args: &[String]) -> Result<(), PackError> {
    let (pos, flags) = parse_manifest_flags(args, FlagMode::Init)?;
    let [out_dir] = pos.as_slice() else {
        return Err(PackError(MOD_USAGE.into()));
    };
    let out_path = Path::new(out_dir);
    let manifest = build_manifest(&flags, out_path)?;
    let mod_id = manifest.id.as_str().to_owned();
    let outcome = scaffold_mod_dir(
        out_path,
        &ModScaffoldOptions {
            manifest,
            template: flags.template,
            schemas_dir: flags.schemas_dir,
        },
    )
    .map_err(|e| PackError(e.to_string()))?;
    println!(
        "initialized mod `{mod_id}` in {out_dir} ({} file(s))",
        outcome.files.len()
    );
    Ok(())
}

fn run_diff(args: &[String]) -> Result<(), PackError> {
    let (pos, flags) = parse_manifest_flags(args, FlagMode::Diff)?;
    let [base, edited, out_dir] = pos.as_slice() else {
        return Err(PackError(MOD_USAGE.into()));
    };
    let allow_derived = flags.allow_derived;
    let out_path = Path::new(out_dir);
    let manifest = build_manifest(&flags, out_path)?;
    let summary = diff_packs(
        Path::new(base),
        Path::new(edited),
        out_path,
        &manifest,
        DiffOptions { allow_derived },
    )
    .map_err(|e| PackError(e.to_string()))?;
    if !summary.derived_items.is_empty() {
        eprintln!(
            "warning: `--allow-derived` exported {} non-delta base item(s) (keep private unless replaced with original work):",
            summary.derived_items.len()
        );
        for item in &summary.derived_items {
            eprintln!("  - {item}");
        }
    }
    println!(
        "wrote mod `{}` to {out_dir} ({} patch file(s), {} asset(s))",
        manifest.id,
        summary.patches.len(),
        summary.assets.len()
    );
    Ok(())
}

fn check_and_load(
    args: &[String],
) -> Result<(psiv_data::mods::PackOverlay, psiv_data::mods::ValidatedPack), PackError> {
    let mut paths = Vec::with_capacity(args.len());
    let mut strict = false;
    let mut flags_end = false;
    for arg in args {
        if !flags_end && arg == "--" {
            flags_end = true;
        } else if !flags_end && arg == "--strict" {
            strict = true;
        } else if !flags_end && arg.starts_with("--") {
            return Err(PackError(format!("unknown flag {arg}\n{MOD_USAGE}")));
        } else {
            paths.push(arg);
        }
    }
    let [base, mod_args @ ..] = paths.as_slice() else {
        return Err(PackError(MOD_USAGE.into()));
    };
    if mod_args.is_empty() {
        return Err(PackError(MOD_USAGE.into()));
    }
    let base = Path::new(base);
    let mod_dirs: Vec<PathBuf> = mod_args.iter().map(PathBuf::from).collect();
    let (overlay, validated) = load_paths(base, &mod_dirs).map_err(|e| PackError(e.to_string()))?;
    for (&event_id, program) in overlay.mod_scenes() {
        psiv_runtime::compile_data_scene(program, &validated.game_data).map_err(|err| {
            let (mod_id, file) = overlay
                .mod_scene_source(event_id)
                .unwrap_or(("unknown", "scenes"));
            PackError(
                ModError::new(
                    mod_id,
                    file,
                    format!("scene 0x{event_id:04X} ({}): {err}", program.name),
                )
                .to_string(),
            )
        })?;
    }
    let mut warning_count = 0_usize;
    for dir in &mod_dirs {
        let notices = audit_mod_shareability(base, dir).map_err(|e| PackError(e.to_string()))?;
        for notice in notices {
            let level = if notice.is_warning() {
                warning_count += 1;
                "warning"
            } else {
                "note"
            };
            eprintln!("{level}: mod `{}`: {notice}", dir.display());
        }
    }
    if strict && warning_count > 0 {
        return Err(PackError(format!(
            "strict check failed: {warning_count} shareability warning(s) found"
        )));
    }
    Ok((overlay, validated))
}

fn run_check(args: &[String]) -> Result<(), PackError> {
    let (overlay, _) = check_and_load(args)?;
    println!(
        "ok: {} mod(s), {} patched file(s), {} replaced asset(s), {} mod scene(s)",
        overlay.active_packs().len(),
        overlay.patched_files().len(),
        overlay.replaced_assets().len(),
        overlay.mod_scenes().len(),
    );
    Ok(())
}

fn run_test(args: &[String]) -> Result<(), PackError> {
    let (overlay, validated) = check_and_load(args)?;
    let report = psiv_runtime::run_mod_smoke_test(&overlay, validated)
        .map_err(|err| PackError(format!("mod smoke test failed: {err}")))?;
    println!(
        "ok: {} mod(s), {} scene(s) completed ({} battle handoff), {} custom trigger(s) exercised, opening={}f{}, save round-trip verified ({} flag(s), {} var(s))",
        report.mods_checked,
        report.scenes_completed,
        report.scenes_entered_battle,
        report.custom_triggers_exercised,
        report.opening_frames,
        if report.opening_entered_battle {
            " [battle]"
        } else {
            ""
        },
        report.save_round_trip_mod_flags,
        report.save_round_trip_mod_vars,
    );
    Ok(())
}

fn collect_positional_no_flags(args: &[String]) -> Result<Vec<&String>, PackError> {
    let mut out = Vec::with_capacity(args.len());
    let mut flags_end = false;
    for arg in args {
        if !flags_end && arg == "--" {
            flags_end = true;
        } else if !flags_end && arg.starts_with("--") {
            return Err(PackError(format!("unknown flag {arg}\n{MOD_USAGE}")));
        } else {
            out.push(arg);
        }
    }
    Ok(out)
}

fn run_map_export(args: &[String]) -> Result<(), PackError> {
    let pos = collect_positional_no_flags(args)?;
    let [base_pack, map_selector, out_tmj] = pos.as_slice() else {
        return Err(PackError(MOD_USAGE.into()));
    };
    let (tiled, stem) = export_pack_map_to_tmj(Path::new(base_pack), map_selector)
        .map_err(|e| PackError(e.to_string()))?;
    let out_path = Path::new(out_tmj);
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| PackError(format!("could not create {}: {e}", parent.display())))?;
    }
    let mut text = serde_json::to_string_pretty(&tiled)
        .map_err(|e| PackError(format!("could not serialize .tmj: {e}")))?;
    text.push('\n');
    fs::write(out_path, text).map_err(|e| PackError(format!("could not write {out_tmj}: {e}")))?;
    println!("exported map `{stem}` to {out_tmj}");
    Ok(())
}

fn run_map_import(args: &[String]) -> Result<(), PackError> {
    let pos = collect_positional_no_flags(args)?;
    let [base_pack, in_tmj, mod_dir] = pos.as_slice() else {
        return Err(PackError(MOD_USAGE.into()));
    };
    let text = fs::read_to_string(in_tmj)
        .map_err(|e| PackError(format!("could not read {in_tmj}: {e}")))?;
    let tiled: TiledMap = serde_json::from_str(&text)
        .map_err(|e| PackError(format!("invalid Tiled JSON in {in_tmj}: {e}")))?;
    let imported =
        import_tmj_to_patch(Path::new(base_pack), &tiled).map_err(|e| PackError(e.to_string()))?;
    match write_imported_map_patch(Path::new(mod_dir), &imported)
        .map_err(|e| PackError(e.to_string()))?
    {
        Some(written) => {
            println!(
                "wrote sparse patch `{}` for map `{}` (collision={}, npcs={}, warps={}, chests={}, interactions={})",
                written.display(),
                imported.pack_stem,
                imported.collision_edits,
                imported.npc_edits,
                imported.warp_edits,
                imported.treasure_edits,
                imported.interaction_edits,
            );
        }
        None => {
            println!(
                "no changes for map `{}` (no patch written)",
                imported.pack_stem
            );
        }
    }
    Ok(())
}

fn run_schema(args: &[String]) -> Result<(), PackError> {
    let mut check_only = false;
    let mut positional = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--check" => check_only = true,
            flag if flag.starts_with("--") => {
                return Err(PackError(format!("unknown flag {flag}\n{MOD_USAGE}")));
            }
            other => positional.push(other),
        }
    }
    let [out_dir] = positional.as_slice() else {
        return Err(PackError(MOD_USAGE.into()));
    };
    let dir = Path::new(out_dir);
    if check_only {
        check_mod_schemas(dir).map_err(|problems| PackError(problems.join("\n")))?;
        println!("ok: schemas in {out_dir} match psiv-data");
    } else {
        let written = write_mod_schemas(dir).map_err(|e| PackError(e.to_string()))?;
        println!("wrote {} schema file(s) to {out_dir}", written.len());
    }
    Ok(())
}

struct StackArgs {
    root: PathBuf,
    selection: Selection,
    strict: bool,
    json: bool,
}

fn next_flag_value<'a>(
    args: &'a [String],
    index: &mut usize,
    flag: &str,
) -> Result<&'a str, String> {
    *index += 1;
    let Some(val) = args.get(*index) else {
        return Err(format!("{flag} requires a value"));
    };
    if val.is_empty() || val.starts_with('-') {
        return Err(format!(
            "{flag} requires a value, got flag-like token `{val}`"
        ));
    }
    Ok(val.as_str())
}

fn parse_stack_args(args: &[String], allow_strict: bool) -> Result<StackArgs, (String, bool)> {
    let want_json = args.iter().any(|a| a == "--json");
    let mut root: Option<PathBuf> = None;
    let mut packs: Vec<PathBuf> = Vec::new();
    let mut mods_dir: Option<PathBuf> = None;
    let mut strict = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                if root.is_some() {
                    return Err(("--root may only be specified once".to_owned(), want_json));
                }
                let val = next_flag_value(args, &mut i, "--root").map_err(|e| (e, want_json))?;
                root = Some(PathBuf::from(val));
            }
            "--pack" => {
                let val = next_flag_value(args, &mut i, "--pack").map_err(|e| (e, want_json))?;
                packs.push(PathBuf::from(val));
            }
            "--mods-dir" => {
                if mods_dir.is_some() {
                    return Err((
                        "--mods-dir may only be specified once".to_owned(),
                        want_json,
                    ));
                }
                let val =
                    next_flag_value(args, &mut i, "--mods-dir").map_err(|e| (e, want_json))?;
                mods_dir = Some(PathBuf::from(val));
            }
            "--strict" if allow_strict => strict = true,
            "--json" => json = true,
            other => {
                return Err((format!("unknown argument `{other}`"), want_json));
            }
        }
        i += 1;
    }
    let Some(root) = root else {
        return Err(("--root is required".to_owned(), want_json));
    };
    if !packs.is_empty() && mods_dir.is_some() {
        return Err((
            "--pack and --mods-dir cannot be combined".to_owned(),
            want_json,
        ));
    }
    let selection = match mods_dir {
        Some(dir) => Selection::Folder(dir),
        None => Selection::Paths(packs),
    };
    Ok(StackArgs {
        root,
        selection,
        strict,
        json,
    })
}

fn run_inspect(args: &[String]) -> Result<ExitCode, PackError> {
    let parsed = match parse_stack_args(args, false) {
        Ok(p) => p,
        Err((msg, true)) => {
            let report = PsivModInspectReport::from_error(msg);
            let text = serde_json::to_string_pretty(&report)
                .map_err(|e| PackError(format!("JSON encode failed: {e}")))?;
            println!("{text}");
            return Ok(ExitCode::from(1));
        }
        Err((msg, false)) => return Err(PackError(format!("{msg}\n{MOD_USAGE}"))),
    };
    let report = inspect_stack(&parsed.root, &parsed.selection, |_, _| Ok(()));
    if parsed.json {
        let text = serde_json::to_string_pretty(&report)
            .map_err(|e| PackError(format!("JSON encode failed: {e}")))?;
        println!("{text}");
    } else {
        print!("{}", report.format_human());
    }
    Ok(if report.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn run_validate(args: &[String]) -> Result<ExitCode, PackError> {
    let parsed = match parse_stack_args(args, true) {
        Ok(p) => p,
        Err((msg, true)) => {
            let report = PsivModValidateReport::from_error(msg);
            let text = serde_json::to_string_pretty(&report)
                .map_err(|e| PackError(format!("JSON encode failed: {e}")))?;
            println!("{text}");
            return Ok(ExitCode::from(1));
        }
        Err((msg, false)) => return Err(PackError(format!("{msg}\n{MOD_USAGE}"))),
    };
    let report = validate_stack(
        &parsed.root,
        &parsed.selection,
        parsed.strict,
        |_, _| Ok(()),
    );
    if parsed.json {
        let text = serde_json::to_string_pretty(&report)
            .map_err(|e| PackError(format!("JSON encode failed: {e}")))?;
        println!("{text}");
    } else {
        print!("{}", report.format_human());
    }
    Ok(if report.base.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn emit_scaffold_error(msg: String, want_json: bool) -> Result<ExitCode, PackError> {
    if want_json {
        let report = PsivScaffoldReport::from_error(msg);
        let text = serde_json::to_string_pretty(&report)
            .map_err(|e| PackError(format!("JSON encode failed: {e}")))?;
        println!("{text}");
        Ok(ExitCode::from(1))
    } else {
        Err(PackError(format!("{msg}\n{MOD_USAGE}")))
    }
}

fn run_scaffold(args: &[String]) -> Result<ExitCode, PackError> {
    let want_json = args.iter().any(|a| a == "--json");
    let mut out_dir: Option<PathBuf> = None;
    let mut id: Option<String> = None;
    let mut name: Option<String> = None;
    let mut kind = PackKind::Overlay;
    let mut base_id: Option<String> = None;
    let mut schemas: Option<String> = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--id" => match next_flag_value(args, &mut i, "--id") {
                Ok(v) => id = Some(v.to_owned()),
                Err(msg) => return emit_scaffold_error(msg, want_json),
            },
            "--name" => match next_flag_value(args, &mut i, "--name") {
                Ok(v) => name = Some(v.to_owned()),
                Err(msg) => return emit_scaffold_error(msg, want_json),
            },
            "--kind" => {
                let raw = match next_flag_value(args, &mut i, "--kind") {
                    Ok(v) => v,
                    Err(msg) => return emit_scaffold_error(msg, want_json),
                };
                kind = match raw {
                    "overlay" => PackKind::Overlay,
                    "total_conversion" | "total-conversion" => PackKind::TotalConversion,
                    other => {
                        return emit_scaffold_error(
                            format!(
                                "invalid --kind `{other}` (expected `overlay` or `total_conversion`)"
                            ),
                            want_json,
                        );
                    }
                };
            }
            "--base" => match next_flag_value(args, &mut i, "--base") {
                Ok(v) => base_id = Some(v.to_owned()),
                Err(msg) => return emit_scaffold_error(msg, want_json),
            },
            "--schemas" => match next_flag_value(args, &mut i, "--schemas") {
                Ok(v) => schemas = Some(v.to_owned()),
                Err(msg) => return emit_scaffold_error(msg, want_json),
            },
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                return emit_scaffold_error(format!("unknown flag `{flag}`"), want_json);
            }
            pos if out_dir.is_none() => out_dir = Some(PathBuf::from(pos)),
            extra => {
                return emit_scaffold_error(
                    format!("unexpected positional argument `{extra}`"),
                    want_json,
                );
            }
        }
        i += 1;
    }
    let Some(out_dir) = out_dir else {
        return emit_scaffold_error("missing <out-dir>".to_owned(), want_json);
    };
    let Some(id) = id else {
        return emit_scaffold_error("--id is required".to_owned(), want_json);
    };
    let report = scaffold_starter_mod(
        &out_dir,
        &id,
        name.as_deref(),
        kind,
        base_id.as_deref(),
        schemas.as_deref(),
    );
    if json {
        let text = serde_json::to_string_pretty(&report)
            .map_err(|e| PackError(format!("JSON encode failed: {e}")))?;
        println!("{text}");
    } else if report.ok {
        println!(
            "scaffolded mod `{}` in {} ({} file(s))",
            report.id,
            report.path,
            report.files.len()
        );
    } else if let Some(err) = &report.error {
        eprintln!("error: {err}");
    }
    Ok(if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}
