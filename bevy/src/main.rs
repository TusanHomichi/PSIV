//! Isolated Bevy development host controls for the sandbox and local packs.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use psiv_bevy_preview::controls::{
    CampFixture, ContinueExpectation, ControlVerdict, READER_RECEIPT_FILE, ResaveOptions,
    StatusFixture, WRITER_RECEIPT_FILE, default_sandbox_pack, run_cache_lifecycle,
    run_camp_fixture, run_continue_reader, run_continue_resave, run_fast_vs_dense_equivalence,
    run_field_status, run_flash_attack, run_live_planes_flow, run_neg_corrupted_readback,
    run_neg_existing_scratch, run_neg_live_planes_errors, run_neg_no_store_save,
    run_neg_save_mutations, run_neg_scratch_in_pack, run_neg_stale_observation,
    run_neg_unsupported_battle, run_save_continue_roundtrip, run_save_writer,
    run_title_field_dialogue, run_verify_all,
};

#[derive(Parser)]
#[command(
    name = "psiv-bevy-preview",
    about = "Isolated Bevy 0.20.1 development host for PSIV Session/Renderer boundary controls"
)]
struct Cli {
    /// Mounted pack. The synthetic controls use the zero-ROM MIT sandbox.
    #[arg(long, default_value_os_t = default_sandbox_pack())]
    pack: PathBuf,

    /// Fresh non-existent scratch/output directory outside --pack.
    #[arg(long)]
    scratch: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum StatusMode {
    Poison,
    Battle,
}

fn battle_formation(value: &str) -> Result<u16, String> {
    psiv_frame::harness::parse_hex_u16(value)
        .ok_or_else(|| "expected a hexadecimal formation".into())
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum CliContinueExpectation {
    LoadAndWalk,
    /// Require every byte of a native slot 1 save to round-trip before walking.
    LoadExact,
    RefuseAtTitle,
}

impl From<CliContinueExpectation> for ContinueExpectation {
    fn from(value: CliContinueExpectation) -> Self {
        match value {
            CliContinueExpectation::LoadAndWalk => Self::LoadAndWalk,
            CliContinueExpectation::LoadExact => Self::LoadExact,
            CliContinueExpectation::RefuseAtTitle => Self::RefuseAtTitle,
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Run all positive and negative controls and write receipt.json.
    VerifyAll,
    /// Positive: Title -> START -> SandboxTown field -> Guide NPC dialogue.
    TitleFieldDialogue,
    /// Positive: fast_step (no render) == dense step RGB24, state, and clocks.
    FastVsDense,
    /// Positive: distinct-process dense SAVE -> fresh-process Title CONTINUE -> walk.
    SaveContinue,
    /// Positive: warm RenderCaches persistence, zero-tick rerender, invalidation, and map warps.
    CacheLifecycle,
    /// Positive: separate live-planes Bevy display path across Title, Dialogue, Camp, and Battle.
    LivePlanesFlow,
    /// Distinct-process writer role: dense keyboard gameplay + System SAVE -> writer_receipt.json.
    SaveWriter {
        /// Zero-based retail save slot (0..3).
        #[arg(long, default_value_t = 0)]
        slot: usize,
    },
    /// Distinct-process reader role: fresh Title CONTINUE (or refusal) -> reader_receipt.json.
    ContinueReader {
        /// Optional read-only source save file seeded into slot 0.
        #[arg(long)]
        seed_slot_0: Option<PathBuf>,
        /// Expected outcome at Title.
        #[arg(long, value_enum, default_value_t = CliContinueExpectation::LoadAndWalk)]
        expect: CliContinueExpectation,
    },
    /// Check battles, Camp commands or chests, then SAVE in isolated storage.
    CampFixture {
        #[arg(long, value_enum)]
        mode: CampFixture,
        /// Read-only slot 1 save for the chosen fixture.
        #[arg(long)]
        source: PathBuf,
    },
    /// Drive DEFEND in a battle-window fixture and record flash-only enemy attacks.
    FlashAttack {
        /// Hexadecimal encounter formation (for example `0x12` or `0x13`).
        #[arg(long, value_parser = battle_formation)]
        formation: u16,
        /// Number of flash attacks to observe before settling.
        #[arg(long, default_value_t = 3)]
        attacks: usize,
    },
    /// Exercise poison or a scripted defeat, then CONTINUE the same save.
    FieldStatus {
        #[arg(long, value_enum)]
        mode: StatusMode,
        /// Read-only slot file to stage before boot.
        #[arg(long)]
        source: PathBuf,
        /// Zero-based slot recorded in the source header.
        #[arg(long, default_value_t = 0)]
        source_slot: usize,
        /// Hexadecimal formation to enter at tick 30. Required for battle only.
        #[arg(long, value_parser = battle_formation)]
        formation: Option<u16>,
    },
    /// Title CONTINUE, one downward step and a Camp SAVE into a different slot.
    ContinueResave {
        /// Read-only slot file to stage before boot.
        #[arg(long)]
        source: PathBuf,
        /// Zero-based slot recorded in the source header.
        #[arg(long, default_value_t = 0)]
        source_slot: usize,
        /// Zero-based destination slot in the isolated save directory.
        #[arg(long, default_value_t = 1)]
        destination_slot: usize,
        /// Optionally inspect this zero-based position in Camp's item list.
        #[arg(long)]
        item_slot: Option<usize>,
        /// Compare the loaded state against the final checkpoint of this receipt.
        #[arg(long)]
        route_receipt: Option<PathBuf>,
    },
    /// Negative: Battle in SandboxHall must be refused by Renderer (no fake pixels).
    NegUnsupportedBattle,
    /// Negative: Unobserved Title advance and mid-tick Field draw must fail closed and clear caches.
    NegStaleObservation,
    /// Negative: Scratch directory inside/overlapping mounted pack must be refused.
    NegScratchInPack,
    /// Negative: Pre-existing scratch directory and dangling symlinks must be refused.
    NegExistingScratch,
    /// Negative: 1-bit flipped RGB24 readback must fail exact comparison.
    NegCorruptedReadback,
    /// Negative: Storeless session must refuse camp SAVE.
    NegNoStoreSave,
    /// Negative: Fresh reader processes must refuse missing, corrupt, and wrong-slot saves.
    NegSaveMutations,
    /// Negative: Live-planes path must fail closed and clear all planes on stale/mid-tick/battle.
    NegLivePlanesErrors,
}

fn print_verdict(verdict: &ControlVerdict) {
    println!(
        "[{}] {} ({}): {}",
        if verdict.passed { "PASS" } else { "FAIL" },
        verdict.name,
        verdict.kind,
        verdict.detail
    );
}

fn finish_verdict(result: Result<ControlVerdict, String>) -> Result<bool, String> {
    let verdict = result?;
    print_verdict(&verdict);
    Ok(verdict.passed)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result: Result<bool, String> = match cli.command {
        Command::VerifyAll => run_verify_all(&cli.pack, &cli.scratch).map(|receipt| {
            println!(
                "adapter={} backend={} device_type={}",
                receipt.adapter.name, receipt.adapter.backend, receipt.adapter.device_type
            );
            for verdict in &receipt.verdicts {
                print_verdict(verdict);
            }
            println!(
                "receipt written: {}",
                cli.scratch.join("receipt.json").display()
            );
            receipt.all_passed
        }),
        Command::TitleFieldDialogue => {
            finish_verdict(run_title_field_dialogue(&cli.pack, &cli.scratch))
        }
        Command::FastVsDense => {
            finish_verdict(run_fast_vs_dense_equivalence(&cli.pack, &cli.scratch))
        }
        Command::SaveContinue => {
            finish_verdict(run_save_continue_roundtrip(&cli.pack, &cli.scratch))
        }
        Command::CacheLifecycle => finish_verdict(run_cache_lifecycle(&cli.pack, &cli.scratch)),
        Command::LivePlanesFlow => finish_verdict(run_live_planes_flow(&cli.pack, &cli.scratch)),
        Command::SaveWriter { slot } => {
            run_save_writer(&cli.pack, &cli.scratch, slot).map(|receipt| {
                println!(
                    "save-writer pid={} slot={} sha256={} receipt={}",
                    receipt.pid,
                    receipt.slot,
                    &receipt.disk_sha256[..12],
                    cli.scratch.join(WRITER_RECEIPT_FILE).display()
                );
                true
            })
        }
        Command::CampFixture { mode, source } => {
            run_camp_fixture(&cli.pack, &cli.scratch, &source, mode).map(|path| {
                println!("camp-fixture receipt={}", path.display());
                true
            })
        }
        Command::FlashAttack { formation, attacks } => {
            run_flash_attack(&cli.pack, &cli.scratch, formation, attacks).map(|path| {
                println!("flash-attack report={}", path.display());
                true
            })
        }
        Command::FieldStatus {
            mode,
            source,
            source_slot,
            formation,
        } => {
            let fixture = match (mode, formation) {
                (StatusMode::Poison, None) => Ok(StatusFixture::Poison),
                (StatusMode::Battle, Some(id)) => Ok(StatusFixture::Battle(id)),
                _ => Err("provide --formation for battle only".to_owned()),
            };
            fixture
                .and_then(|fixture| {
                    run_field_status(&cli.pack, &cli.scratch, &source, source_slot, fixture)
                })
                .map(|receipt| {
                    println!("field-status receipt={}", receipt.display());
                    true
                })
        }
        Command::ContinueResave {
            source,
            source_slot,
            destination_slot,
            item_slot,
            route_receipt,
        } => {
            let options = ResaveOptions {
                source,
                source_slot,
                destination_slot,
                item_slot,
                route_receipt,
            };
            run_continue_resave(&cli.pack, &cli.scratch, &options).map(|receipt| {
                println!("continue-resave receipt={}", receipt.display());
                true
            })
        }
        Command::ContinueReader {
            seed_slot_0,
            expect,
        } => run_continue_reader(
            &cli.pack,
            &cli.scratch,
            seed_slot_0.as_deref(),
            expect.into(),
        )
        .map(|receipt| {
            println!(
                "continue-reader pid={} window={} slots={:?} receipt={}",
                receipt.pid,
                receipt.title_window,
                receipt.title_slots,
                cli.scratch.join(READER_RECEIPT_FILE).display()
            );
            true
        }),
        Command::NegUnsupportedBattle => {
            finish_verdict(run_neg_unsupported_battle(&cli.pack, &cli.scratch))
        }
        Command::NegStaleObservation => {
            finish_verdict(run_neg_stale_observation(&cli.pack, &cli.scratch))
        }
        Command::NegScratchInPack => {
            finish_verdict(run_neg_scratch_in_pack(&cli.pack, &cli.scratch))
        }
        Command::NegExistingScratch => {
            finish_verdict(run_neg_existing_scratch(&cli.pack, &cli.scratch))
        }
        Command::NegCorruptedReadback => {
            finish_verdict(run_neg_corrupted_readback(&cli.pack, &cli.scratch))
        }
        Command::NegNoStoreSave => finish_verdict(run_neg_no_store_save(&cli.pack, &cli.scratch)),
        Command::NegSaveMutations => {
            finish_verdict(run_neg_save_mutations(&cli.pack, &cli.scratch))
        }
        Command::NegLivePlanesErrors => {
            finish_verdict(run_neg_live_planes_errors(&cli.pack, &cli.scratch))
        }
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
