//! Unified `psiv-bevy mods <inspect|validate|scaffold>` CLI subcommand wired
//! to `kit_ui::cli` via `psiv_pack::mods_report` WITH Naga WGSL shader
//! validation.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Subcommand};
use psiv_data::mods::{PackKind, Selection};
use psiv_pack::mods_report::{inspect_stack, scaffold_starter_mod, validate_stack};

use crate::windowed::mod_presentation::validate_wgsl_with_naga;

/// `psiv-bevy mods <inspect|validate|scaffold>` subcommand arguments.
#[derive(Debug, Clone, Args)]
pub struct ModsCliArgs {
    #[command(subcommand)]
    pub command: ModsSubcommand,
}

#[derive(Debug, Clone, Subcommand)]
pub enum ModsSubcommand {
    /// Inspect a root pack and active mods (including WASM, theme, audio cues,
    /// and Naga WGSL shader validation).
    Inspect {
        /// Installed root pack directory.
        #[arg(long, value_name = "DIR")]
        root: PathBuf,
        /// Explicit mod overlay directory (may be repeated).
        #[arg(long = "pack", value_name = "DIR", conflicts_with = "mods_dir")]
        packs: Vec<PathBuf>,
        /// Mods directory to scan.
        #[arg(long, value_name = "DIR", conflicts_with = "packs")]
        mods_dir: Option<PathBuf>,
        /// Emit machine-readable JSON on stdout (even on failure).
        #[arg(long)]
        json: bool,
    },
    /// Strictly validate a root pack and active mods (including WASM, scenes,
    /// presentation, and Naga WGSL shader validation).
    Validate {
        /// Installed root pack directory.
        #[arg(long, value_name = "DIR")]
        root: PathBuf,
        /// Explicit mod overlay directory (may be repeated).
        #[arg(long = "pack", value_name = "DIR", conflicts_with = "mods_dir")]
        packs: Vec<PathBuf>,
        /// Mods directory to scan.
        #[arg(long, value_name = "DIR", conflicts_with = "packs")]
        mods_dir: Option<PathBuf>,
        /// Fail validation if any shader/presentation warning is present.
        #[arg(long)]
        strict: bool,
        /// Emit machine-readable JSON on stdout (even on failure).
        #[arg(long)]
        json: bool,
    },
    /// Scaffold a valid starter mod directory using `kit-ui::cli`.
    Scaffold {
        /// Target new directory to create.
        out_dir: PathBuf,
        /// New pack identifier.
        #[arg(long)]
        id: String,
        /// Human-readable display name (defaults to `--id`).
        #[arg(long)]
        name: Option<String>,
        /// Pack kind (`overlay` or `total_conversion`).
        #[arg(long, default_value = "overlay")]
        kind: String,
        /// Optional required base root pack id (overlays only).
        #[arg(long)]
        base: Option<String>,
        /// Optional relative POSIX path to schema directory for `.vscode/settings.json`.
        #[arg(long)]
        schemas: Option<String>,
        /// Emit machine-readable JSON on stdout (even on failure).
        #[arg(long)]
        json: bool,
    },
}

/// Runs `psiv-bevy mods <inspect|validate|scaffold>` and returns an OS exit code
/// (`0` on success, `1` on validation/scaffold error).
pub fn run_mods_cli(args: ModsCliArgs) -> ExitCode {
    match args.command {
        ModsSubcommand::Inspect {
            root,
            packs,
            mods_dir,
            json,
        } => {
            let selection = match mods_dir {
                Some(dir) => Selection::Folder(dir),
                None => Selection::Paths(packs),
            };
            let report = inspect_stack(&root, &selection, validate_wgsl_with_naga);
            if json {
                match serde_json::to_string_pretty(&report) {
                    Ok(text) => println!("{text}"),
                    Err(err) => {
                        eprintln!("error: JSON encode failed: {err}");
                        return ExitCode::from(1);
                    }
                }
            } else {
                print!("{}", report.format_human());
            }
            if report.is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        ModsSubcommand::Validate {
            root,
            packs,
            mods_dir,
            strict,
            json,
        } => {
            let selection = match mods_dir {
                Some(dir) => Selection::Folder(dir),
                None => Selection::Paths(packs),
            };
            let report = validate_stack(&root, &selection, strict, validate_wgsl_with_naga);
            if json {
                match serde_json::to_string_pretty(&report) {
                    Ok(text) => println!("{text}"),
                    Err(err) => {
                        eprintln!("error: JSON encode failed: {err}");
                        return ExitCode::from(1);
                    }
                }
            } else {
                print!("{}", report.format_human());
            }
            if report.base.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        ModsSubcommand::Scaffold {
            out_dir,
            id,
            name,
            kind,
            base,
            schemas,
            json,
        } => {
            let parsed_kind = match kind.as_str() {
                "overlay" => PackKind::Overlay,
                "total_conversion" => PackKind::TotalConversion,
                other => {
                    let msg = format!(
                        "invalid --kind `{other}` (expected `overlay` or `total_conversion`)"
                    );
                    if json {
                        let report = psiv_pack::mods_report::PsivScaffoldReport {
                            ok: false,
                            path: out_dir.display().to_string(),
                            id,
                            files: Vec::new(),
                            error: Some(msg),
                        };
                        if let Ok(text) = serde_json::to_string_pretty(&report) {
                            println!("{text}");
                        }
                    } else {
                        eprintln!("error: {msg}");
                    }
                    return ExitCode::from(1);
                }
            };
            let report = scaffold_starter_mod(
                &out_dir,
                &id,
                name.as_deref(),
                parsed_kind,
                base.as_deref(),
                schemas.as_deref(),
            );
            if json {
                match serde_json::to_string_pretty(&report) {
                    Ok(text) => println!("{text}"),
                    Err(err) => {
                        eprintln!("error: JSON encode failed: {err}");
                        return ExitCode::from(1);
                    }
                }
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
            if report.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
    }
}
