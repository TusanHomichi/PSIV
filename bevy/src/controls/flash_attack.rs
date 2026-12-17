//! Flash-only enemy attack observation in the Bevy live-planes host.
//!
//! Launches a `PSIV_DEBUG_BATTLE_WINDOW=top` fixture at the requested
//! formation (`0x12` Locusta, `0x13` Sand Newt), enters DEFEND through COMD
//! using real keyboard edges, checks that telemetry remains flat, captures
//! `idle.png`, `flash.png`, and `final.png` with bit-exact GPU readbacks, and
//! writes an atomic `report.json` under `--scratch`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use psiv_frame::harness::{
    HarnessStepper, LaunchSelectors, ShotSchedule, observed_battle_menu, observed_play_state,
};
use psiv_runtime::Button;
use serde_json::{Value, json};

use super::assert_flat_telemetry;
use super::receipt::write_json_receipt;
use super::seeded::{Directories, Shot, check_saves};
use crate::bevy_host::HostTelemetry;
use crate::isolation::IsolatedPaths;
use crate::keymap::primary_key;
use crate::session_host::{BootConfig, DisplayPath, PsivPreviewHost};
use kit_bevy_host::AdapterPolicy;

const DEFEND: usize = 4;
const SETTLE_TICKS: usize = 30;
const TIMEOUT_TICKS: usize = 3000;
const NO_BATTLE_TICKS: usize = 300;
const COOLDOWN_TICKS: u8 = 6;
const WHITE: [u64; 4] = [255, 255, 255, 255];

fn battle_window_stepper(formation: u16) -> Result<HarnessStepper, String> {
    if matches!(formation, 0x88 | 0x89) {
        return Err("choose a live formation, not a static battle probe".into());
    }
    let formation_hex = format!("{formation:x}");
    let selectors = LaunchSelectors::from_lookup(
        |name| match name {
            "PSIV_DEBUG_BATTLE_WINDOW" => Some(OsString::from("top")),
            "PSIV_DEBUG_BATTLE_FORMATION" => Some(OsString::from(&formation_hex)),
            _ => None,
        },
        std::iter::empty::<OsString>(),
    );
    Ok(HarnessStepper::new(selectors, ShotSchedule::Unset))
}

fn defend_menu_button(cursor: usize) -> Button {
    if cursor == DEFEND {
        Button::Speak
    } else if (DEFEND + 5 - (cursor % 5)) % 5 <= 2 {
        Button::Right
    } else {
        Button::Left
    }
}

fn parse_rgba(value: &Value) -> Option<[u64; 4]> {
    let items = value.as_array()?;
    if items.len() != 4 {
        return None;
    }
    let channel = |entry: &Value| entry.as_u64().filter(|n| *n <= 255);
    Some([
        channel(&items[0])?,
        channel(&items[1])?,
        channel(&items[2])?,
        channel(&items[3])?,
    ])
}

fn is_tinted_rgba(value: &Value) -> bool {
    parse_rgba(value).is_some_and(|rgba| rgba != WHITE)
}

fn all_clear(enemies: &[Value]) -> bool {
    enemies.iter().all(|enemy| enemy["attack"].is_null())
}

fn all_clean(enemies: &[Value]) -> bool {
    !enemies.is_empty()
        && enemies
            .iter()
            .all(|enemy| enemy["attack"].is_null() && parse_rgba(&enemy["tint"]) == Some(WHITE))
}

struct FlashObserver {
    formation: u16,
    attacks_wanted: usize,
    tick: usize,
    rounds: usize,
    complete: bool,
    reason: String,
    telemetry_flat: bool,
    in_battle: bool,
    cooldown: u8,
    release: bool,
    settle: Option<usize>,
    previous: BTreeMap<i64, Option<String>>,
    attacks_seen: usize,
    recorded_attacks: Vec<Value>,
    party: Value,
    message: Value,
    idle: Value,
    final_bodies: Value,
    idle_shot: Option<Shot>,
    flash_shot: Option<Shot>,
    final_shot: Option<Shot>,
}

impl FlashObserver {
    fn new(formation: u16, attacks_wanted: usize) -> Self {
        Self {
            formation,
            attacks_wanted,
            tick: 0,
            rounds: 0,
            complete: false,
            reason: String::new(),
            telemetry_flat: true,
            in_battle: false,
            cooldown: 0,
            release: false,
            settle: None,
            previous: BTreeMap::new(),
            attacks_seen: 0,
            recorded_attacks: Vec::new(),
            party: Value::Null,
            message: Value::String(String::new()),
            idle: Value::Null,
            final_bodies: Value::Null,
            idle_shot: None,
            flash_shot: None,
            final_shot: None,
        }
    }

    fn stop(&mut self, reason: impl Into<String>) {
        self.reason = reason.into();
    }

    fn capture_checked(
        &mut self,
        host: &mut PsivPreviewHost,
        label: &str,
        battle: &Value,
        baseline: HostTelemetry,
    ) -> Result<Option<Shot>, String> {
        let shot = Shot::capture(host, label, battle.clone())?;
        if let Err(err) = assert_flat_telemetry(baseline, host.telemetry()) {
            self.telemetry_flat = false;
            self.stop(err);
            return Ok(None);
        }
        if !host
            .live_planes_snapshot()
            .is_some_and(|snap| snap.stage_visible)
        {
            self.stop("unexpected stage visibility");
            return Ok(None);
        }
        Ok(Some(shot))
    }

    fn drive(&mut self, host: &mut PsivPreviewHost, baseline: HostTelemetry) -> Result<(), String> {
        let mut next_button: Option<Button> = None;
        for step_index in 0..TIMEOUT_TICKS {
            let held = next_button.map(primary_key);
            host.fast_step(held.as_slice())?;
            if let Some(err) = host.state().latched_step_error() {
                self.stop(format!("step {}: {err}", step_index + 1));
                return Ok(());
            }
            self.tick = step_index + 1;
            if host.presenter().tick() != self.tick as u64 {
                self.stop(format!(
                    "expected tick {}, got {}",
                    self.tick,
                    host.presenter().tick()
                ));
                return Ok(());
            }
            if let Err(err) = assert_flat_telemetry(baseline, host.telemetry()) {
                self.telemetry_flat = false;
                self.stop(err);
                return Ok(());
            }

            if let Some(party) = observed_play_state(host.session(), host.presenter())
                .and_then(|mut state| state.remove("party_status"))
            {
                self.party = party;
            }
            // Pass `Some(0)` for `children` schema parity with `verdict.rs` while
            // `assert_flat_telemetry` proves zero spawned entities/images.
            let Some(battle) = observed_battle_menu(host.session(), host.presenter(), Some(0))
            else {
                if !self.in_battle && self.tick > NO_BATTLE_TICKS {
                    self.stop(format!("no battle started by tick {NO_BATTLE_TICKS}"));
                    return Ok(());
                }
                if self.in_battle {
                    self.stop(format!(
                        "the battle ended before {} attacks",
                        self.attacks_wanted
                    ));
                    return Ok(());
                }
                next_button = None;
                continue;
            };

            if !self.in_battle {
                if !battle["enemies"].as_array().is_some_and(|e| all_clean(e)) {
                    self.idle = battle["enemies"].clone();
                    self.stop("enemies were not clean at idle capture");
                    return Ok(());
                }
                let Some(shot) = self.capture_checked(host, "idle", &battle, baseline)? else {
                    return Ok(());
                };
                self.in_battle = true;
                self.idle = battle["enemies"].clone();
                self.idle_shot = Some(shot);
            }

            self.message = battle["message"].clone();
            if !self.observe_attacks(host, baseline, &battle)? {
                return Ok(());
            }

            if let Some(rem) = self.settle {
                if rem == 0 {
                    if self.flash_shot.is_none() {
                        self.stop("no flash capture recorded");
                        return Ok(());
                    }
                    if !battle["enemies"].as_array().is_some_and(|e| all_clean(e)) {
                        self.stop("enemies were not clean at final capture");
                        return Ok(());
                    }
                    let Some(shot) = self.capture_checked(host, "final", &battle, baseline)? else {
                        return Ok(());
                    };
                    self.final_bodies = battle["enemies"].clone();
                    self.final_shot = Some(shot);
                    self.complete = true;
                    return Ok(());
                }
                self.settle = Some(rem - 1);
                next_button = None;
                continue;
            }

            next_button = if std::mem::take(&mut self.release) {
                None
            } else if self.cooldown > 0 {
                self.cooldown -= 1;
                None
            } else {
                let enemies = battle["enemies"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                if self.attacks_seen >= self.attacks_wanted
                    && battle["ready"] == true
                    && all_clear(enemies)
                {
                    self.settle = Some(SETTLE_TICKS);
                    None
                } else if battle["ready"] == true {
                    if battle["menu"].is_null() {
                        self.rounds += 1;
                        self.release = true;
                        self.cooldown = COOLDOWN_TICKS;
                        Some(Button::Speak)
                    } else if let Some(cursor) = battle["menu"]["cursor"].as_u64() {
                        self.release = true;
                        self.cooldown = COOLDOWN_TICKS;
                        Some(defend_menu_button(cursor as usize))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
        }
        self.stop("timed out");
        Ok(())
    }

    fn observe_attacks(
        &mut self,
        host: &mut PsivPreviewHost,
        baseline: HostTelemetry,
        battle: &Value,
    ) -> Result<bool, String> {
        let Some(enemies) = battle["enemies"].as_array() else {
            return Ok(true);
        };
        for enemy in enemies {
            let Some(fighter) = enemy["fighter"].as_i64() else {
                continue;
            };
            let kind = enemy["attack"].as_str().map(str::to_owned);
            let changed = self.previous.get(&fighter) != Some(&kind);
            if let Some(ref attack_name) = kind
                && changed
            {
                self.recorded_attacks.push(json!({
                    "tick": self.tick,
                    "fighter": fighter,
                    "enemy_id": enemy["enemy_id"],
                    "attack": attack_name,
                    "tint": enemy["tint"],
                    "children": enemy["children"],
                }));
                if attack_name != "flash" {
                    self.stop(format!(
                        "fighter {fighter} drew a {attack_name} attack, not flash"
                    ));
                    return Ok(false);
                }
                if !is_tinted_rgba(&enemy["tint"]) {
                    self.stop(format!(
                        "fighter {fighter} flash attack left the body untinted"
                    ));
                    return Ok(false);
                }
                self.attacks_seen += 1;
                if self.flash_shot.is_none() {
                    let Some(shot) = self.capture_checked(host, "flash", battle, baseline)? else {
                        return Ok(false);
                    };
                    if self
                        .idle_shot
                        .as_ref()
                        .is_some_and(|idle| shot.rgb_sha256() == idle.rgb_sha256())
                    {
                        self.flash_shot = Some(shot);
                        self.stop("flash attack frame did not change displayed pixels");
                        return Ok(false);
                    }
                    self.flash_shot = Some(shot);
                }
            }
            self.previous.insert(fighter, kind);
        }
        Ok(true)
    }

    fn report_json(&self, host: &PsivPreviewHost) -> Value {
        json!({
            "host": "bevy",
            "formation": format!("{:#05x}", self.formation),
            "complete": self.complete,
            "reason": self.reason,
            "tick": self.tick,
            "rounds": self.rounds,
            "telemetry_flat": self.telemetry_flat,
            "adapter": host.adapter_receipt(),
            "party": self.party,
            "message": self.message,
            "idle": self.idle,
            "attacks": self.recorded_attacks,
            "final": self.final_bodies,
            "captures": {
                "idle": self.idle_shot.as_ref().map(Shot::description),
                "flash": self.flash_shot.as_ref().map(Shot::description),
                "final": self.final_shot.as_ref().map(Shot::description),
            },
        })
    }
}

/// Drive DEFEND in a battle-window fixture (`0x12` Locusta or `0x13` Sand Newt)
/// and record flash-only enemy attacks, flat host telemetry, and bit-exact GPU captures.
///
/// # Errors
///
/// Refuses ambient `PSIV_SETTINGS`, zero `--attacks`, static probe formations (`0x88`/`0x89`),
/// adapter/isolation failures, incomplete/timed-out runs, telemetry drift, or un-tinted/static
/// flash captures.
pub fn run_flash_attack(
    pack: &Path,
    scratch: &Path,
    formation: u16,
    attacks: usize,
) -> Result<PathBuf, String> {
    if std::env::var_os("PSIV_SETTINGS").is_some() {
        return Err("unset PSIV_SETTINGS for the flash-attack check".into());
    }
    if attacks == 0 {
        return Err("--attacks must be positive".into());
    }
    let stepper = battle_window_stepper(formation)?;
    let paths = IsolatedPaths::create(pack, scratch)?;
    let directories = Directories::pin(&paths)?;
    let config = BootConfig {
        pack_dir: paths.pack_dir().to_owned(),
        scratch_dir: paths.scratch_dir().to_owned(),
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let mut host = PsivPreviewHost::from_field_fixture(&config, paths, stepper)?;
    host.adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;
    let baseline = host.telemetry();

    let mut observer = FlashObserver::new(formation, attacks);
    observer.drive(&mut host, baseline)?;

    directories.verify(host.paths())?;
    check_saves(host.paths(), &[])?;
    host.paths().verify_pack_untouched()?;

    for shot in [
        &observer.idle_shot,
        &observer.flash_shot,
        &observer.final_shot,
    ]
    .into_iter()
    .flatten()
    {
        shot.write(host.paths(), &directories)?;
        shot.verify(host.paths())?;
    }

    let report = observer.report_json(&host);
    let report_path = host.paths().scratch_dir().join("report.json");
    write_json_receipt(&report_path, &report)?;
    directories.verify(host.paths())?;
    check_saves(host.paths(), &[])?;
    host.paths().verify_pack_untouched()?;

    if observer.complete && observer.telemetry_flat {
        Ok(report_path)
    } else {
        Err(if observer.reason.is_empty() {
            "flash-attack observation did not complete".into()
        } else {
            observer.reason
        })
    }
}

#[cfg(test)]
mod tests {
    use psiv_frame::harness::DebugVar;

    use super::*;

    #[test]
    fn defend_navigation_picks_shortest_wrap_path() {
        assert_eq!(defend_menu_button(0), Button::Left);
        assert_eq!(defend_menu_button(1), Button::Left);
        assert_eq!(defend_menu_button(2), Button::Right);
        assert_eq!(defend_menu_button(3), Button::Right);
        assert_eq!(defend_menu_button(4), Button::Speak);
    }

    #[test]
    fn battle_window_stepper_configures_top_and_hex_formation() {
        let stepper = battle_window_stepper(0x12).expect("valid formation");
        assert_eq!(
            stepper.selectors().value(DebugVar::BattleWindow),
            Some("top")
        );
        assert_eq!(stepper.selectors().battle_formation(), 0x12);
    }

    #[test]
    fn battle_window_stepper_refuses_static_probes() {
        for formation in [0x88, 0x89] {
            let err = battle_window_stepper(formation).expect_err("static probe refused");
            assert!(err.contains("static battle probe"), "{err}");
        }
    }

    #[test]
    fn tinted_rgba_requires_non_white_four_channel_color() {
        assert!(is_tinted_rgba(&json!([255, 224, 224, 255])));
        assert!(!is_tinted_rgba(&json!([255, 255, 255, 255])));
        assert!(!is_tinted_rgba(&json!([256, 0, 0, 255])));
        assert!(!is_tinted_rgba(&json!([255, 224, 224])));
        assert!(!is_tinted_rgba(&Value::Null));
    }

    #[test]
    fn all_clean_requires_non_empty_untinted_idle_enemies() {
        let clean = json!({"attack": Value::Null, "tint": [255, 255, 255, 255]});
        let attacking = json!({"attack": "flash", "tint": [255, 255, 255, 255]});
        let tinted = json!({"attack": Value::Null, "tint": [255, 224, 224, 255]});

        assert!(all_clean(&[clean.clone(), clean.clone()]));
        assert!(!all_clean(&[]));
        assert!(!all_clean(&[clean.clone(), attacking]));
        assert!(!all_clean(&[clean, tinted]));
    }
}
