//! Drive battles, Camp commands and chests by keyboard, then SAVE through Camp.
//! The observations precede input and each draw follows that step.

mod actions;

use std::path::{Path, PathBuf};

use psiv_frame::harness::{DebugVar, HarnessStepper, LaunchSelectors, ShotSchedule};
use psiv_runtime::Button;
use serde_json::json;

use super::{
    assert_flat_telemetry,
    seeded::{
        Shot,
        observation::{
            Observation, SaveProof, battle_stepper, check_saved_location, check_staged, observe,
            publish,
        },
        open_host,
    },
};
use crate::{isolation::IsolatedPaths, keymap::primary_key, session_host::PsivPreviewHost};
use actions::{Action, Script};

const SOURCE: usize = 0;
// The same normal encounter as the post-victory save fixtures in psiv-runtime.
const FORMATION: u16 = 0x8a;

/// Diagnostics always start from a private copy of slot 1.
#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
pub enum CampFixture {
    /// Chaz and Hahn earn techniques with their first skill already spent.
    Progression,
    /// Walk the STATUS pages of a reordered five-person party.
    Status,
    /// Put enemies to sleep with Raja's RIMIT.
    Rimit,
    /// Have Raja cure and revive his party before victory.
    BattleRecovery,
    /// Use Gryz's CRASH and BROSE and check the remaining resources.
    DeathAbilities,
    /// Use HINAS and RYUKA to reach MILE from the Tonoe basement.
    Travel,
    /// Take the same route with ESCAPIPE and two TELEPIPEs.
    Pipes,
    /// Cancel RES, heal the caster, then repair Demi and save over the private copy.
    CampAbilities,
    /// Obtain the item inside an ordinary chest and try to reopen it.
    Chest,
    /// Obtain the item inside a white chest and try to reopen it.
    ChestWhite,
    /// Collect meseta despite a full inventory.
    ChestMeseta,
    /// Protect a key item, return the contents, then discard a duplicate.
    ChestFull,
}

impl CampFixture {
    fn name(self) -> &'static str {
        match self {
            Self::Progression => "progression",
            Self::Status => "status",
            Self::Rimit => "rimit",
            Self::BattleRecovery => "battle-recovery",
            Self::DeathAbilities => "death-abilities",
            Self::Travel => "travel",
            Self::Pipes => "pipes",
            Self::CampAbilities => "camp-abilities",
            Self::Chest => "chest",
            Self::ChestWhite => "chest-white",
            Self::ChestMeseta => "chest-meseta",
            Self::ChestFull => "chest-full",
        }
    }

    fn formation(self) -> Option<u16> {
        match self {
            Self::Progression
            | Self::Status
            | Self::Rimit
            | Self::BattleRecovery
            | Self::DeathAbilities => Some(FORMATION),
            _ => None,
        }
    }

    fn destination(self) -> usize {
        if self == Self::CampAbilities {
            SOURCE
        } else {
            1
        }
    }

    fn stepper(self) -> Result<HarnessStepper, String> {
        if let Some(id) = self.formation() {
            return battle_stepper(id);
        }
        // Only Finding Alshline needs scene dialogue to advance unattended.
        let selectors = LaunchSelectors::from_lookup(
            |name| {
                (self == Self::ChestFull && name == DebugVar::AutocloseScene.name())
                    .then(|| "1".into())
            },
            [],
        );
        Ok(HarnessStepper::new(selectors, ShotSchedule::Unset))
    }

    fn limit(self) -> u64 {
        match self {
            Self::Progression | Self::Rimit | Self::BattleRecovery => 18_000,
            Self::Status | Self::DeathAbilities => 16_000,
            Self::Travel | Self::Pipes => 6_000,
            Self::CampAbilities
            | Self::Chest
            | Self::ChestWhite
            | Self::ChestMeseta
            | Self::ChestFull => 8_000,
        }
    }
}

/// Run one diagnostic in fresh isolated storage. The next process may use
/// the saved slot as the source for `continue-resave`.
///
/// # Errors
///
/// Refuses invalid input, any lost observation or draw, failed commands
/// and a missing, repeated or misdirected Camp SAVE.
pub fn run_camp_fixture(
    pack: &Path,
    scratch: &Path,
    source: &Path,
    fixture: CampFixture,
) -> Result<PathBuf, String> {
    if std::env::var_os("PSIV_SETTINGS").is_some() {
        return Err("unset PSIV_SETTINGS for the camp fixture".into());
    }
    let stepper = fixture.stepper()?;
    let paths = IsolatedPaths::create_for_continue(pack, scratch, source, SOURCE)?;
    let (mut host, directories) = open_host(paths, Some((SOURCE, stepper)))?;
    check_saved_location(&host, SOURCE)?;
    let baseline = host.telemetry();
    let mut script = Script::new(fixture, host.session().runtime())?;
    let mut run = Run::default();
    let saved = run.drive(&mut host, &mut script, fixture)?;
    assert_flat_telemetry(baseline, host.telemetry())?;
    let mut details = json!({"mode":fixture.name(), "formation":fixture.formation()});
    script.describe(&mut details);
    publish(
        &host,
        &directories,
        SOURCE,
        if fixture == CampFixture::CampAbilities {
            SaveProof::UpdatedCopy(&saved)
        } else {
            SaveProof::NewSlot(fixture.destination(), &saved)
        },
        &run.observations,
        details,
    )
}

#[derive(Default)]
struct Run {
    release: bool,
    cooldown: u8,
    observations: Vec<Observation>,
    saved: Option<Vec<u8>>,
}

impl Run {
    fn next_action(
        &mut self,
        decide: impl FnOnce() -> Result<Action, String>,
    ) -> Result<Action, String> {
        // The release consumes its own tick before the eight cooldown ticks.
        if std::mem::take(&mut self.release) {
            return Ok(Action::Wait);
        }
        if self.cooldown > 0 {
            self.cooldown -= 1;
            return Ok(Action::Wait);
        }
        let action = decide()?;
        match &action {
            Action::Press(_) | Action::RecordAndPress(_, _) => {
                self.release = true;
                self.cooldown = 8;
            }
            Action::Record(_, pause) => self.cooldown = *pause,
            Action::Wait | Action::Finish => {}
        }
        Ok(action)
    }

    fn drive(
        &mut self,
        host: &mut PsivPreviewHost,
        script: &mut Script,
        fixture: CampFixture,
    ) -> Result<Vec<u8>, String> {
        for tick in 0..fixture.limit() {
            if host.presenter().tick() != tick || !host.presenter().is_synced_with(host.session()) {
                return Err(format!("lost a camp fixture step before {tick}"));
            }
            let action = self.next_action(|| script.decide(host.state()))?;
            let mut capture = None;
            let mut key = None;
            match action {
                Action::Wait => {}
                Action::Press(button) => key = Some(primary_key(button)),
                Action::Record(label, _) => {
                    let (state, _) =
                        observe(host).map_err(|e| format!("{label} at {tick}: {e}"))?;
                    capture = Some((label, state));
                }
                Action::RecordAndPress(label, button) => {
                    let (state, _) =
                        observe(host).map_err(|e| format!("{label} at {tick}: {e}"))?;
                    capture = Some((label, state));
                    key = Some(primary_key(button));
                }
                Action::Finish => {
                    return self.saved.take().ok_or_else(|| "missing Camp SAVE".into());
                }
            }

            let saving = key == Some(primary_key(Button::Speak))
                && host.session().camp_view().is_some_and(|view| {
                    view.page == psiv_runtime::CampPage::SaveSlots
                        && view.save_selection == fixture.destination()
                });
            if saving {
                check_staged(host, SOURCE)?;
            }
            host.fast_step(key.as_slice())?;
            if let Some(error) = host.state().latched_step_error() {
                return Err(format!("camp step {}: {error}", tick + 1));
            }
            if tick + 1 == 30
                && fixture.formation().is_some()
                && (!host.session().battle_active()
                    || host.session().runtime().battle_roster().is_none())
            {
                return Err("the live battle did not start at tick 30".into());
            }
            if let Some(error) = host.state().last_camp_save_error() {
                return Err(format!("Camp SAVE: {error}"));
            }
            if let Some(slot) = host.state().last_camp_save_written() {
                if slot != fixture.destination() || self.saved.is_some() || !saving {
                    return Err("unexpected Camp SAVE acknowledgement".into());
                }
                self.saved = Some(
                    host.session()
                        .runtime()
                        .slot_bytes(slot)
                        .map_err(|e| e.to_string())?,
                );
            }
            if let Some((label, state)) = capture {
                self.observations.push(Observation {
                    shot: Shot::capture(host, &label, state)?,
                    draw_tick: host.presenter().tick(),
                });
            }
        }
        Err(format!(
            "{} did not finish in {} ticks",
            fixture.name(),
            fixture.limit()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isolation::sha256_hex;
    use psiv_runtime::Runtime;
    use serde_json::Value;
    use std::fs;

    fn temp_root(label: &str) -> PathBuf {
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!(
                "psiv-camp-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        fs::create_dir(&root).unwrap();
        root
    }

    fn sandbox_slot0_bytes(pack: &Path) -> Vec<u8> {
        let data = psiv_data::GameData::load(pack).unwrap();
        let battles = psiv_data::BattleFiles::load(pack).unwrap();
        let field = psiv_runtime::Session::start(data)
            .with_battles(battles)
            .field()
            .unwrap();
        field.snapshot_sram_bytes().unwrap()
    }

    #[test]
    fn camp_fixture_names_and_tick_limits() {
        for (fixture, name, limit) in [
            (CampFixture::Progression, "progression", 18_000),
            (CampFixture::Status, "status", 16_000),
            (CampFixture::Rimit, "rimit", 18_000),
            (CampFixture::BattleRecovery, "battle-recovery", 18_000),
            (CampFixture::DeathAbilities, "death-abilities", 16_000),
            (CampFixture::Travel, "travel", 6_000),
            (CampFixture::Pipes, "pipes", 6_000),
            (CampFixture::CampAbilities, "camp-abilities", 8_000),
            (CampFixture::Chest, "chest", 8_000),
            (CampFixture::ChestWhite, "chest-white", 8_000),
            (CampFixture::ChestMeseta, "chest-meseta", 8_000),
            (CampFixture::ChestFull, "chest-full", 8_000),
        ] {
            assert_eq!(fixture.name(), name);
            assert_eq!(fixture.limit(), limit);
        }
    }

    #[test]
    fn press_waits_for_release_and_eight_cooldown_ticks() {
        let mut run = Run::default();
        assert_eq!(
            run.next_action(|| Ok(Action::Press(Button::Speak)))
                .unwrap(),
            Action::Press(Button::Speak)
        );
        assert_eq!((run.release, run.cooldown), (true, 8));
        for _ in 0..9 {
            assert_eq!(
                run.next_action(|| panic!("decided on release or during cooldown"))
                    .unwrap(),
                Action::Wait
            );
        }
        assert_eq!((run.release, run.cooldown), (false, 0));
        assert_eq!(
            run.next_action(|| Ok(Action::Press(Button::Down))).unwrap(),
            Action::Press(Button::Down)
        );
    }

    #[test]
    fn record_pauses_for_its_ticks_and_wait_or_finish_are_free() {
        let mut run = Run::default();
        assert_eq!(
            run.next_action(|| Ok(Action::Record("learned-01".into(), 3)))
                .unwrap(),
            Action::Record("learned-01".into(), 3)
        );
        assert_eq!((run.release, run.cooldown), (false, 3));
        for _ in 0..3 {
            assert_eq!(
                run.next_action(|| panic!("decided while paused for a capture"))
                    .unwrap(),
                Action::Wait
            );
        }
        assert_eq!((run.release, run.cooldown), (false, 0));
        assert_eq!(run.next_action(|| Ok(Action::Wait)).unwrap(), Action::Wait);
        assert_eq!((run.release, run.cooldown), (false, 0));
        assert_eq!(
            run.next_action(|| Ok(Action::Finish)).unwrap(),
            Action::Finish
        );
        assert_eq!((run.release, run.cooldown), (false, 0));
        assert_eq!(
            run.next_action(|| Ok(Action::Press(Button::Speak)))
                .unwrap(),
            Action::Press(Button::Speak)
        );
    }

    #[test]
    #[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
    fn observe_and_publish_check_the_destination_save_under_lavapipe() {
        let root = temp_root("publish");
        let pack = crate::controls::default_sandbox_pack();
        let source_bytes = sandbox_slot0_bytes(&pack);
        let source = root.join("slot0.sram");
        fs::write(&source, &source_bytes).unwrap();
        let scratch = root.join("run");
        let paths = IsolatedPaths::create_for_continue(&pack, &scratch, &source, SOURCE).unwrap();
        let (mut host, directories) =
            open_host(paths, Some((SOURCE, battle_stepper(FORMATION).unwrap()))).unwrap();
        check_saved_location(&host, SOURCE).unwrap();

        let (state, rgb) = observe(&mut host).unwrap();
        let draw_tick = host.presenter().tick();
        let observations = vec![Observation {
            shot: Shot::from_rgb("publish-field", state, &rgb).unwrap(),
            draw_tick,
        }];
        let destination = CampFixture::Status.destination();
        let saved = host.session().runtime().slot_bytes(destination).unwrap();
        let saved_path = Runtime::slot_path(host.paths().save_dir(), destination).unwrap();
        fs::write(&saved_path, &saved).unwrap();

        let details = json!({"mode": "status", "formation": FORMATION});
        let receipt_path = publish(
            &host,
            &directories,
            SOURCE,
            SaveProof::NewSlot(destination, &saved),
            &observations,
            details.clone(),
        )
        .unwrap();
        let receipt: Value = serde_json::from_slice(&fs::read(&receipt_path).unwrap()).unwrap();
        assert_eq!(receipt["complete"], json!(true));
        assert_eq!(receipt["source_slot"], json!(SOURCE));
        assert_eq!(receipt["source_sha256"], json!(sha256_hex(&source_bytes)));
        assert_eq!(receipt["destination_slot"], json!(destination));
        assert_eq!(receipt["saved_sha256"], json!(sha256_hex(&saved)));
        assert_eq!(receipt["mode"], json!("status"));
        assert_eq!(receipt["formation"], json!(FORMATION));
        let entry = &receipt["observations"][0];
        assert_eq!(entry["label"], json!("publish-field"));
        assert_eq!(entry["tick"], json!(draw_tick));
        assert_eq!(entry["draw_tick"], json!(draw_tick));
        let capture = host.paths().scratch_dir().join("publish-field.png");
        assert_eq!(
            entry["capture_file_sha256"],
            json!(sha256_hex(&fs::read(capture).unwrap()))
        );

        let mut altered = saved.clone();
        altered[0] ^= 0xff;
        fs::write(&saved_path, altered).unwrap();
        let error = publish(
            &host,
            &directories,
            SOURCE,
            SaveProof::NewSlot(destination, &saved),
            &observations,
            details.clone(),
        )
        .unwrap_err();
        assert!(
            error.contains("Camp SAVE differs from the acknowledged session"),
            "{error}"
        );

        fs::remove_file(&saved_path).unwrap();
        let error = publish(
            &host,
            &directories,
            SOURCE,
            SaveProof::NewSlot(destination, &saved),
            &observations,
            details,
        )
        .unwrap_err();
        assert!(error.contains("missing isolated save slot 1"), "{error}");

        drop(directories);
        drop(host);
        fs::remove_dir_all(root).unwrap();
    }
}
