//! `psiv-pack mod <init|diff|check|schema>` subcommands (#118, #789, #790).

use std::path::Path;

use psiv_data::mods::{
    DiffOptions, ModManifest, PackOverlay, audit_mod_shareability, check_mod_schemas,
    diff_packs_with_options, init_mod_dir, load_mod, write_mod_schemas,
};
use psiv_pack::PackError;

pub const MOD_USAGE: &str = "\
usage:
  psiv-pack mod init <out-dir> --id <id> [--name <name>] [--version <ver>]
  psiv-pack mod diff <base-pack> <edited-pack> <out-dir> [--id <id>] [--name <name>] [--version <ver>] [--allow-derived]
  psiv-pack mod check <base-pack> <mod-dir>...
  psiv-pack mod schema <out-dir> [--check]";

pub fn run_mod(args: &[String]) -> Result<(), PackError> {
    let Some((sub, rest)) = args.split_first() else {
        return Err(PackError(MOD_USAGE.into()));
    };
    match sub.as_str() {
        "init" => run_init(rest),
        "diff" => run_diff(rest),
        "check" => run_check(rest),
        "schema" => run_schema(rest),
        _ => Err(PackError(MOD_USAGE.into())),
    }
}

struct ManifestFlags {
    id: Option<String>,
    name: Option<String>,
    version: String,
    author: Option<String>,
    description: Option<String>,
    order: i32,
    allow_derived: bool,
}

fn parse_manifest_flags(
    args: &[String],
    accept_allow_derived: bool,
) -> Result<(Vec<String>, ManifestFlags), PackError> {
    let mut positional = Vec::new();
    let mut flags = ManifestFlags {
        id: None,
        name: None,
        version: "1.0.0".to_owned(),
        author: None,
        description: None,
        order: 100,
        allow_derived: false,
    };
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if let Some(flag) = arg.strip_prefix("--") {
            if flag == "allow-derived" {
                if !accept_allow_derived {
                    return Err(PackError(format!("unknown flag --{flag}\n{MOD_USAGE}")));
                }
                flags.allow_derived = true;
                i += 1;
                continue;
            }
            if !matches!(
                flag,
                "id" | "name" | "version" | "author" | "description" | "order"
            ) {
                return Err(PackError(format!("unknown flag --{flag}\n{MOD_USAGE}")));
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
                "author" => flags.author = Some(val.clone()),
                "description" => flags.description = Some(val.clone()),
                "order" => {
                    flags.order = val
                        .parse::<i32>()
                        .map_err(|e| PackError(format!("invalid --order {val:?}: {e}")))?;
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

fn build_manifest(flags: ManifestFlags, default_id: &Path) -> Result<ModManifest, PackError> {
    let id = match flags.id {
        Some(id) => id,
        None => default_id
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| PackError("pass --id <mod-id>".into()))?,
    };
    let name = flags.name.unwrap_or_else(|| id.clone());
    let mut manifest = ModManifest::new(id, name, flags.version);
    manifest.author = flags.author;
    manifest.description = flags.description;
    manifest.order = flags.order;
    Ok(manifest)
}

fn run_init(args: &[String]) -> Result<(), PackError> {
    let (pos, flags) = parse_manifest_flags(args, false)?;
    let [out_dir] = pos.as_slice() else {
        return Err(PackError(MOD_USAGE.into()));
    };
    let out_path = Path::new(out_dir);
    let manifest = build_manifest(flags, out_path)?;
    init_mod_dir(out_path, &manifest).map_err(|e| PackError(e.to_string()))?;
    println!("initialized mod `{}` in {out_dir}", manifest.id);
    Ok(())
}

fn run_diff(args: &[String]) -> Result<(), PackError> {
    let (pos, flags) = parse_manifest_flags(args, true)?;
    let [base, edited, out_dir] = pos.as_slice() else {
        return Err(PackError(MOD_USAGE.into()));
    };
    let allow_derived = flags.allow_derived;
    let out_path = Path::new(out_dir);
    let manifest = build_manifest(flags, out_path)?;
    let summary = diff_packs_with_options(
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

fn run_check(args: &[String]) -> Result<(), PackError> {
    // `check` takes no flags; after `--` every argument is a path.
    let mut paths = Vec::with_capacity(args.len());
    let mut flags_end = false;
    for arg in args {
        if !flags_end && arg == "--" {
            flags_end = true;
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
    let mut mods = Vec::with_capacity(mod_args.len());
    for mod_arg in mod_args {
        let loaded = load_mod(Path::new(mod_arg)).map_err(|e| PackError(e.to_string()))?;
        mods.push(loaded);
    }
    let (overlay, validated) =
        PackOverlay::load_validated(base, &mods).map_err(|e| PackError(e.to_string()))?;
    for (event_id, program) in overlay.mod_scenes() {
        validate_mod_scene(program, &validated.game_data).map_err(|detail| {
            PackError(format!(
                "scene 0x{event_id:04X} ({}): {detail}",
                program.name
            ))
        })?;
    }
    for m in &mods {
        let notices = audit_mod_shareability(base, m).map_err(|e| PackError(e.to_string()))?;
        for notice in notices {
            let level = if notice.is_warning() {
                "warning"
            } else {
                "note"
            };
            eprintln!("{level}: mod `{}`: {notice}", m.manifest.id);
        }
    }
    println!(
        "ok: {} mod(s), {} patched file(s), {} replaced asset(s), {} mod scene(s)",
        overlay.active_mods().len(),
        overlay.patched_files().len(),
        overlay.replaced_assets().len(),
        overlay.mod_scenes().len(),
    );
    Ok(())
}

fn validate_mod_scene(
    program: &psiv_data::DataSceneProgram,
    data: &psiv_data::GameData,
) -> Result<(), String> {
    if program.ops.is_empty() {
        return Err("scene must contain at least one op".to_owned());
    }
    if let Some(map_id) = program.target_map
        && data.map(psiv_data::MapId(map_id)).is_none()
    {
        return Err(format!("target_map 0x{map_id:04X} does not exist in pack"));
    }
    let len = program.ops.len();
    for (idx, op) in program.ops.iter().enumerate() {
        let check_target = |label: &str, target: usize| -> Result<(), String> {
            if target >= len {
                Err(format!(
                    "op {idx}: {label} target {target} out of range (ops len {len})"
                ))
            } else {
                Ok(())
            }
        };
        match op {
            psiv_data::DataSceneOp::Jump { to } => check_target("jump", *to)?,
            psiv_data::DataSceneOp::BranchFlag {
                if_set, if_clear, ..
            } => {
                check_target("if_set", *if_set)?;
                check_target("if_clear", *if_clear)?;
            }
            psiv_data::DataSceneOp::BranchChoice { if_yes, if_no } => {
                check_target("if_yes", *if_yes)?;
                check_target("if_no", *if_no)?;
            }
            psiv_data::DataSceneOp::BranchDialogueEnd { if_ended } => {
                check_target("if_ended", *if_ended)?;
            }
            psiv_data::DataSceneOp::BranchIfAligned {
                if_aligned, if_not, ..
            } => {
                check_target("if_aligned", *if_aligned)?;
                check_target("if_not", *if_not)?;
            }
            psiv_data::DataSceneOp::BranchIfActorGreater {
                if_greater, if_not, ..
            } => {
                check_target("if_greater", *if_greater)?;
                check_target("if_not", *if_not)?;
            }
            psiv_data::DataSceneOp::BranchIfActorCoord {
                if_true, if_false, ..
            } => {
                check_target("if_true", *if_true)?;
                check_target("if_false", *if_false)?;
            }
            psiv_data::DataSceneOp::BranchIfPartyMember {
                if_present,
                if_absent,
                ..
            } => {
                check_target("if_present", *if_present)?;
                check_target("if_absent", *if_absent)?;
            }
            psiv_data::DataSceneOp::BranchIfMoneyBelow {
                if_below, if_not, ..
            } => {
                check_target("if_below", *if_below)?;
                check_target("if_not", *if_not)?;
            }
            psiv_data::DataSceneOp::BranchIfInventoryFull { if_full, if_not } => {
                check_target("if_full", *if_full)?;
                check_target("if_not", *if_not)?;
            }
            psiv_data::DataSceneOp::BranchIfVehicle {
                if_mounted,
                if_on_foot,
            } => {
                check_target("if_mounted", *if_mounted)?;
                check_target("if_on_foot", *if_on_foot)?;
            }
            psiv_data::DataSceneOp::LoadMap { map, .. }
                if data.map(psiv_data::MapId(*map)).is_none() =>
            {
                return Err(format!("op {idx}: load_map 0x{map:04X} not found in pack"));
            }
            _ => {}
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
