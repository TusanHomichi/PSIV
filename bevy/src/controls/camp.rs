//! After a battle driven by ordinary keyboard input, inspect the levels
//! or all five STATUS pages, then SAVE through Camp. The diagnostics use
//! the original drivers' observation ticks and deferred draws.

mod actions;

use std::path::{Path, PathBuf};

use psiv_runtime::Button;
use serde_json::json;

use super::{
    assert_flat_telemetry,
    seeded::{
        Shot,
        observation::{Observation, battle_stepper, check_saved_location, observe, publish},
        open_host,
    },
};
use crate::{isolation::IsolatedPaths, keymap::primary_key, session_host::PsivPreviewHost};
use actions::{Action, Script};

const SOURCE: usize = 0;
const DESTINATION: usize = 1;
// The same normal encounter as the post-victory save fixtures in psiv-runtime.
const FORMATION: u16 = 0x8a;

/// Isolated test scenarios. Both read slot 1 and write slot 2.
#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
pub enum CampFixture {
    /// Chaz and Hahn earn techniques with their first skill already spent.
    Progression,
    /// Walk the STATUS pages of a reordered five-person party.
    Status,
}

impl CampFixture {
    fn name(self) -> &'static str {
        match self {
            Self::Progression => "progression",
            Self::Status => "status",
        }
    }

    fn limit(self) -> u64 {
        match self {
            Self::Progression => 18_000,
            Self::Status => 16_000,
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
    let stepper = battle_stepper(FORMATION)?;
    let paths = IsolatedPaths::create_for_continue(pack, scratch, source, SOURCE)?;
    let (mut host, directories) = open_host(paths, Some((SOURCE, stepper)))?;
    check_saved_location(&host, SOURCE)?;
    let baseline = host.telemetry();
    let mut script = Script::new(fixture);
    let mut run = Run::default();
    let saved = run.drive(&mut host, &mut script, fixture)?;
    assert_flat_telemetry(baseline, host.telemetry())?;
    let mut details = json!({"mode":fixture.name(), "formation":FORMATION});
    if fixture == CampFixture::Progression {
        details["learned"] = json!(script.learned);
    }
    publish(
        &host,
        &directories,
        SOURCE,
        Some((DESTINATION, &saved)),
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
            Action::Press(_) => {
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
                    let (state, _) = observe(host)?;
                    capture = Some((label, state));
                }
                Action::Finish => {
                    return self.saved.take().ok_or_else(|| "missing Camp SAVE".into());
                }
            }

            host.fast_step(key.as_slice())?;
            if let Some(error) = host.state().latched_step_error() {
                return Err(format!("camp step {}: {error}", tick + 1));
            }
            if tick + 1 == 30
                && (!host.session().battle_active()
                    || host.session().runtime().battle_roster().is_none())
            {
                return Err("the live battle did not start at tick 30".into());
            }
            if let Some(error) = host.state().last_camp_save_error() {
                return Err(format!("Camp SAVE: {error}"));
            }
            if let Some(slot) = host.state().last_camp_save_written() {
                if slot != DESTINATION
                    || self.saved.is_some()
                    || key != Some(primary_key(Button::Speak))
                {
                    return Err("unexpected Camp SAVE acknowledgement".into());
                }
                self.saved = Some(
                    host.session()
                        .runtime()
                        .slot_bytes(DESTINATION)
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
