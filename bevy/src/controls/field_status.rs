//! Run the two isolated defeat fixtures through real keyboard edges.
//! The battle fixture uses the same tick-30 hook as scheduled captures.
//! No fixture can change the slot after startup.

use std::path::{Path, PathBuf};

use psiv_core::{Cell, Direction, RETAIL_SLOT_COUNT, RetailLocation, RetailSlot, battle::status};
use psiv_frame::harness::{
    BATTLE_ARGUMENT, HarnessStepper, LaunchSelectors, ShotSchedule, observed_battle_menu,
    observed_play_state,
};
use psiv_runtime::{Button, FieldNotice, MenuPage, MenuView, TitlePhase, TitleWindow};
use serde_json::{Value, json};

use super::{
    assert_flat_telemetry, assert_idempotent_exact_readback,
    receipt::write_json_receipt,
    seeded::{Shot, check_saves, open_host},
};
use crate::{
    isolation::{IsolatedPaths, read_regular_non_symlink_bytes, sha256_hex},
    keymap::primary_key,
    session_host::PsivPreviewHost,
};

/// Initial conditions for the two save-backed defeat probes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusFixture {
    /// CONTINUE at Title and walk until poison ends the party.
    Poison,
    /// Load the slot directly and enter the specified encounter at tick 30.
    Battle(u16),
}

impl StatusFixture {
    fn check_start(self, state: &Value) -> Result<(), String> {
        let leader = &state["party_status"][0];
        let valid = match self {
            Self::Poison => {
                leader["hp"] == 2
                    && leader["status"]
                        .as_u64()
                        .is_some_and(|bits| bits & u64::from(status::POISONED) != 0)
            }
            Self::Battle(_) => leader["hp"] == 1,
        };
        if !valid {
            return Err("loaded leader does not match the requested defeat fixture".into());
        }
        Ok(())
    }

    fn battle(self, slot: usize) -> Result<Option<(usize, HarnessStepper)>, String> {
        match self {
            Self::Poison => Ok(None),
            Self::Battle(0x88 | 0x89) => {
                Err("choose a live formation, not a static battle probe".into())
            }
            Self::Battle(id) => {
                let args = [format!("{BATTLE_ARGUMENT}{id:x}").into()];
                let selectors = LaunchSelectors::from_lookup(|_| None, args);
                Ok(Some((
                    slot,
                    HarnessStepper::new(selectors, ShotSchedule::Unset),
                )))
            }
        }
    }
}

/// Observe a field or battle defeat and CONTINUE from the unchanged save.
///
/// # Errors
///
/// Refuses invalid seeds or selectors, unexpected inputs, state or draw
/// mismatches, missing defeat landmarks and changed inputs or output files.
pub fn run_field_status(
    pack: &Path,
    scratch: &Path,
    source: &Path,
    slot: usize,
    fixture: StatusFixture,
) -> Result<PathBuf, String> {
    if std::env::var_os("PSIV_SETTINGS").is_some() || slot >= RETAIL_SLOT_COUNT {
        return Err("unset PSIV_SETTINGS and select an in-range source slot".into());
    }
    let battle = fixture.battle(slot)?;
    let paths = IsolatedPaths::create_for_continue(pack, scratch, source, slot)?;
    let (mut host, directories) = open_host(paths, battle)?;
    let baseline = host.telemetry();
    let mut run = Run::new(fixture, slot);
    run.drive(&mut host)?;
    assert_flat_telemetry(baseline, host.telemetry())?;
    let paths = host.paths();
    let seed = &paths.seeded_slots()[&slot];
    let verify = || -> Result<(), String> {
        directories.verify(paths)?;
        check_saves(paths, &[slot])?;
        if sha256_hex(&read_regular_non_symlink_bytes(
            &seed.dest,
            "staged source",
        )?) != seed.sha256
        {
            return Err("staged save changed during defeat or CONTINUE".into());
        }
        paths.verify_all_untouched()
    };
    verify()?;
    for observation in &run.observations {
        observation.shot.write(paths, &directories)?;
    }
    verify()?;
    for observation in &run.observations {
        observation.shot.verify(paths)?;
    }
    let observations: Vec<_> = run.observations.iter().map(Observation::describe).collect();
    let (mode, formation) = match fixture {
        StatusFixture::Poison => ("poison", None),
        StatusFixture::Battle(id) => ("battle", Some(id)),
    };
    let report = json!({
        "complete": true, "fixture": true, "mode": mode, "formation": formation,
        "adapter": host.adapter_receipt(), "path": psiv_data::capture::BEVY_LIVE_PLANES_PATH,
        "pack_sha256": paths.pack_sha256(), "pid": std::process::id(),
        "source_slot": slot, "source_sha256": seed.sha256,
        "steps": run.steps, "observations": observations,
    });
    let receipt = paths.scratch_dir().join("receipt.json");
    directories.verify(paths)?;
    write_json_receipt(&receipt, &report)?;
    Ok(receipt)
}

struct Observation {
    shot: Shot,
    draw_tick: u64,
}

impl Observation {
    fn describe(&self) -> Value {
        let mut item = self.shot.description();
        item["tick"] = self.shot.state["tick"].clone();
        item["draw_tick"] = self.draw_tick.into();
        item
    }
}

// Read actual synchronized texture visibility, including the single-frame
// poison flash. Never infer a successful upload from a runtime event.
fn observe(host: &mut PsivPreviewHost) -> Result<(Value, Vec<u8>), String> {
    let rgb = assert_idempotent_exact_readback(host, "status observation", true)?;
    let live = host.live_planes_snapshot().ok_or("missing live display")?;
    let mut state = observed_play_state(host.session(), host.presenter())
        .ok_or("unobserved field-status tick")?;
    let battle = observed_battle_menu(host.session(), host.presenter(), None);
    for (name, value) in [
        ("battle", json!(battle)),
        ("poison_flash", json!(live.poison_flash_visible)),
        ("text_plane_visible", json!(live.text_visible)),
    ] {
        if state.insert(name.into(), value).is_some() {
            return Err(format!("duplicate status field {name}"));
        }
    }
    Ok((Value::Object(state), rgb))
}

// Compare the runtime's read-only slot encoding with the original location.
// Comparing only the two loads would miss a repeatable wrong spawn.
fn check_saved_location(host: &PsivPreviewHost, slot: usize) -> Result<(), String> {
    let location = |bytes: &[u8]| -> Result<RetailLocation, String> {
        RetailSlot::from_bytes(bytes, slot)
            .and_then(|save| save.decode())
            .map(|save| save.location)
            .map_err(|error| error.to_string())
    };
    let seed = &host.paths().seeded_slots()[&slot];
    let original = read_regular_non_symlink_bytes(&seed.dest, "staged source")?;
    let current = host
        .session()
        .runtime()
        .slot_bytes(slot)
        .map_err(|error| error.to_string())?;
    if sha256_hex(&original) != seed.sha256 || location(&original)? != location(&current)? {
        return Err("loaded field location differs from the original slot".into());
    }
    Ok(())
}

#[derive(Default)]
struct Decision {
    button: Option<Button>,
    label: Option<String>,
}

struct Run {
    fixture: StatusFixture,
    slot: usize,
    observations: Vec<Observation>,
    steps: usize,
    previous: Option<Cell>,
    notice: Option<(FieldNotice, bool)>,
    cooldown: u8,
    release: bool,
    at_title_after_defeat: bool,
    loaded: bool,
}

impl Run {
    fn new(fixture: StatusFixture, slot: usize) -> Self {
        Self {
            fixture,
            slot,
            observations: Vec::new(),
            steps: 0,
            previous: None,
            notice: None,
            cooldown: 0,
            release: false,
            at_title_after_defeat: false,
            loaded: false,
        }
    }

    fn drive(&mut self, host: &mut PsivPreviewHost) -> Result<(), String> {
        for _ in 0..12_000 {
            let action = self.decide(host)?;
            let observation = action
                .label
                .map(|label| observe(host).map(|(state, _)| (label, state)))
                .transpose()?;
            if let Some((label, state)) = &observation {
                if label == "fixture-start" {
                    self.fixture.check_start(state)?;
                }
                if matches!(label.as_str(), "fixture-start" | "continued-after-defeat") {
                    check_saved_location(host, self.slot)?;
                }
            }
            let tick = host.presenter().tick();
            host.fast_step(action.button.map(primary_key).as_slice())?;
            if let Some(error) = host.state().latched_step_error() {
                return Err(format!("step {}: {error}", tick + 1));
            }
            if host.presenter().tick() != tick + 1 {
                return Err(format!("lost a status step after {tick}"));
            }
            if tick + 1 == 30
                && matches!(self.fixture, StatusFixture::Battle(_))
                && (!host.session().battle_active()
                    || host.session().runtime().battle_roster().is_none())
            {
                return Err("the requested live battle did not start at tick 30".into());
            }
            // The physics observer sampled before the next field update and
            // saved the completed draw. The process observer sampled the
            // already completed frame for a flash, before it could expire.
            if let Some((label, state)) = observation {
                self.capture(host, &label, state)?;
                if label == "continued-after-defeat" {
                    return self.verify_restored();
                }
            }
            if host.presenter().display().poison_flash() && !self.has("poison-flash") {
                let (state, rgb) = observe(host)?;
                if state["poison_flash"] != true {
                    return Err("poison flash never reached the live display".into());
                }
                self.observations.push(Observation {
                    shot: Shot::from_rgb("poison-flash", state, &rgb)?,
                    draw_tick: host.presenter().tick(),
                });
            }
        }
        Err("field-status did not complete within 12000 ticks".into())
    }

    fn capture(
        &mut self,
        host: &mut PsivPreviewHost,
        label: &str,
        state: Value,
    ) -> Result<(), String> {
        let shot = Shot::capture(host, label, state)?;
        self.observations.push(Observation {
            shot,
            draw_tick: host.presenter().tick(),
        });
        Ok(())
    }

    fn has(&self, label: &str) -> bool {
        self.observations.iter().any(|o| o.shot.label == label)
    }

    fn decide(&mut self, host: &PsivPreviewHost) -> Result<Decision, String> {
        let mut next = Decision::default();
        if std::mem::take(&mut self.release) {
            return Ok(next);
        }
        let session = host.session();
        let rt = session.runtime();
        let presenter = host.presenter();
        if session.title().is_some() && rt.game_over() && !self.at_title_after_defeat {
            self.at_title_after_defeat = true;
            self.loaded = false;
            self.cooldown = 20;
            next.label = Some("game-over-title".into());
        }
        if self.cooldown != 0 {
            self.cooldown -= 1;
            return Ok(next);
        }
        let transition = presenter.display().transition().is_some();
        if let Some(title) = session.title() {
            if title.phase == TitlePhase::Menu
                && (title.window != TitleWindow::SaveOptions || title.cursor != 0)
            {
                return Err("title did not offer CONTINUE".into());
            }
            if title.phase == TitlePhase::Slots {
                if title.cursor != self.slot
                    || title.slots != std::array::from_fn(|i| i == self.slot)
                {
                    return Err("CONTINUE is not selecting the isolated slot".into());
                }
                self.loaded = true;
            }
            next.button = Some(Button::Speak);
        } else if self.at_title_after_defeat {
            if !transition {
                next.label = Some("continued-after-defeat".into());
            }
        } else if presenter.battle_active() {
            if self.fixture == StatusFixture::Poison {
                return Err("unexpected encounter during the poison walk".into());
            }
            if let Some(view) = presenter.stage().view() {
                if view.finishing
                    && view.message.ends_with("defeated...!")
                    && !self.has("defeat-message")
                {
                    next.label = Some("defeat-message".into());
                }
                if view.ready {
                    next.button = Some(match view.menu.as_ref() {
                        Some(MenuView::Top { .. }) | None => Button::Speak,
                        Some(MenuView::Commands(menu)) if menu.page == MenuPage::Actions => {
                            if menu.cursor < 4 {
                                Button::Right
                            } else {
                                Button::Speak
                            }
                        }
                        _ => return Err("unexpected defeat command menu".into()),
                    });
                }
            }
        } else {
            let cell = rt.state().cell();
            if let Some(old) = self.previous
                && self.fixture == StatusFixture::Poison
                && !rt.state().is_stepping()
                && !transition
                && old != cell
            {
                let dir = if self.steps.is_multiple_of(2) {
                    Direction::Down
                } else {
                    Direction::Up
                };
                if old.neighbor(dir) != Some(cell) {
                    return Err("poison walk did not take the requested field step".into());
                }
                self.steps += 1;
                self.previous = Some(cell);
            }
            if let Some(notice) = rt.field_notice() {
                match self.notice {
                    Some((current, seen)) if current == notice => {
                        if !seen {
                            next.label = Some(format!("notice-{}", self.observations.len()));
                            self.notice = Some((notice, true));
                            self.cooldown = 4;
                        } else if rt.dialogue_open() {
                            next.button = Some(Button::Cancel);
                        }
                    }
                    _ => {
                        self.notice = Some((notice, false));
                        self.cooldown = 15;
                    }
                }
            } else {
                self.notice = None;
                if !rt.game_over()
                    && !transition
                    && !rt.state().is_stepping()
                    && !rt.dialogue_open()
                {
                    if self.previous.is_none() {
                        if self.fixture == StatusFixture::Poison && !self.loaded {
                            return Err("poison walk did not start through Title CONTINUE".into());
                        }
                        next.label = Some("fixture-start".into());
                        self.previous = Some(cell);
                    }
                    if self.fixture == StatusFixture::Poison && self.steps < 8 {
                        next.button = Some(if self.steps.is_multiple_of(2) {
                            Button::Down
                        } else {
                            Button::Up
                        });
                    }
                }
            }
        }
        if next.button.is_some() {
            self.release = true;
            self.cooldown = 8;
        }
        Ok(next)
    }

    fn verify_restored(&self) -> Result<(), String> {
        let first = &self
            .observations
            .first()
            .ok_or("missing fixture start")?
            .shot;
        let last = &self
            .observations
            .last()
            .ok_or("missing final CONTINUE")?
            .shot;
        match self.fixture {
            StatusFixture::Poison => {
                if self.steps != 8
                    || !self.has("poison-flash")
                    || !self
                        .observations
                        .iter()
                        .any(|o| o.shot.state["field_notice"] == "Perished")
                {
                    return Err("incomplete poison walk or missing notice".into());
                }
            }
            StatusFixture::Battle(_) => {
                if !self.has("defeat-message") {
                    return Err("missing battle defeat message".into());
                }
            }
        }
        if !self.loaded || first.label != "fixture-start" || !self.has("game-over-title") {
            return Err("missing defeat or CONTINUE milestone".into());
        }
        check_restored_field(&first.state, &last.state)
    }
}

fn check_restored_field(first: &Value, last: &Value) -> Result<(), String> {
    for k in [
        "game_over",
        "title",
        "dialogue",
        "stepping",
        "scene",
        "transition",
    ] {
        if last[k] != false {
            return Err(format!("CONTINUE did not settle on the field ({k})"));
        }
    }
    for k in ["field_notice", "battle"] {
        if last.get(k) != Some(&Value::Null) {
            return Err(format!("CONTINUE did not clear {k}"));
        }
    }
    for k in [
        "world",
        "leader",
        "flags",
        "map",
        "cell",
        "party_status",
        "party_resources",
        "inventory",
        "money",
    ] {
        if first[k].is_null() || first[k] != last[k] {
            return Err(format!("CONTINUE did not restore {k}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_field_requires_the_saved_state_and_a_settled_field() {
        let start = json!({
            "world": 0, "leader": 1, "flags": [4], "map": 0, "cell": [2,3],
            "party_status": [{"hp": 2}], "party_resources": [{"tp": 1}],
            "inventory": [0], "money": 10, "tick": 18,
            "game_over": false, "title": false, "dialogue": false,
            "stepping": false, "scene": false, "transition": false,
            "field_notice": null, "battle": null
        });
        let mut end = start.clone();
        end["tick"] = 471.into();
        check_restored_field(&start, &end).unwrap();
        for key in start.as_object().unwrap().keys().filter(|k| *k != "tick") {
            let mut changed = end.clone();
            changed[key] = true.into();
            assert!(check_restored_field(&start, &changed).is_err(), "{key}");
            changed.as_object_mut().unwrap().remove(key);
            assert!(
                check_restored_field(&changed, &changed).is_err(),
                "missing {key}"
            );
        }
    }
}
