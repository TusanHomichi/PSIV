//! Sprite placements and the command-idle verification fixture.
use psiv_data::BattleFiles;
use psiv_runtime::{BattleLoadView, BattleStart, BattleView, EnemyStatus, PartyStatus, Runtime};

/// Data the renderer needs to compose one encounter. These are copied out of
/// pack/runtime records so the Godot node never borrows either lower layer.
pub struct BattleSetup {
    /// The field map the battle started on, for diagnostics.
    pub map_id: u16,
    /// The background `Battle_SetupBackground` draws, as the runtime chose
    /// it ([`psiv_runtime::Runtime::battle_background`]). `None` when the
    /// pack's tables pick none.
    pub background: Option<u8>,
    /// The mounted selector, when this is the one-fighter vehicle surface,
    /// which draws the machine's panel and no body sprite.
    pub vehicle_index: Option<u16>,
    /// Initial elapsed idle-overlay ticks. The tape-07 command-idle receipt at
    /// frame 25000 needs a non-zero fixture offset because its three live tile
    /// pieces have different cadences; normal encounters retain phase zero.
    pub enemy_animation_phase_ticks: usize,
    pub party: Vec<PartyPlacement>,
    pub enemies: Vec<EnemyPlacement>,
}

/// A diagnostic fixture installs a view at an explicitly seeded phase
/// before the first loop. Advancing here as well would count that loop
/// twice on the preemptive window fixture. Live battles use the session's
/// complete frame instead, including its initial update.
pub fn fixture_frame(view: BattleView) -> psiv_runtime::BattleFrame {
    psiv_runtime::BattleFrame {
        view: Some(view),
        ..psiv_runtime::BattleFrame::default()
    }
}

impl BattleSetup {
    /// Initial diagnostic command window, with the supplied placements at
    /// full HP and no statuses. Live combat uses the session's actual view.
    #[must_use]
    pub fn command_idle_view(&self) -> BattleView {
        let party = self
            .party
            .iter()
            .map(|member| PartyStatus {
                fighter: member.fighter_id,
                name: member.name.as_str().into(),
                hp: member.hp,
                max_hp: member.hp,
                tp: member.tp,
                status: 0,
            })
            .collect();
        let enemies = self
            .enemies
            .iter()
            .map(|enemy| EnemyStatus {
                fighter: enemy.fighter_id,
                name: enemy.name.as_str().into(),
                visible: true,
                enemy_id: enemy.enemy_id,
                position: None,
            })
            .collect();
        BattleView::command_idle(party, enemies)
    }

    /// The entry upload freezes the first overlay advance for the whole roll.
    pub fn from_load(
        files: &BattleFiles,
        runtime: &Runtime,
        view: BattleLoadView,
    ) -> Result<Self, String> {
        let mut setup = Self::from_start(files, runtime, view.start)?;
        setup.enemy_animation_phase_ticks = view.enemy_animation_phase_ticks;
        Ok(setup)
    }

    /// The window fixtures in certify use tape 07's background and
    /// overlay clock unless the capture names its own map or phase. Both
    /// the client and the software comparison start from this selection.
    pub fn window_fixture(
        files: &BattleFiles,
        runtime: &Runtime,
        formation: u16,
        map: Option<u16>,
        phase: Option<usize>,
    ) -> Result<Self, String> {
        let mut setup = Self::from_start(files, runtime, BattleStart::Encounter(formation))?;
        let (event, map) = map.map_or((Some(0), 0x17), |id| (None, id));
        setup.map_id = map;
        setup.background = runtime.battle_background_on(event, map);
        setup.enemy_animation_phase_ticks = phase.unwrap_or(ORACLE_ENEMY_PHASE_TICKS);
        Ok(setup)
    }

    /// Resolve the actual location's background, party and formation.
    /// The script operand of an event battle indexes the boss records.
    pub fn from_start(
        files: &BattleFiles,
        runtime: &Runtime,
        start: BattleStart,
    ) -> Result<Self, String> {
        let (formation, event_battle) = match start {
            BattleStart::Encounter(id) => (
                files
                    .formations
                    .formations
                    .iter()
                    .find(|f| f.id == Some(id))
                    .ok_or_else(|| format!("encounter rolled unknown formation {id:#05x}"))?,
                None,
            ),
            BattleStart::EventBattle(index) => (
                files
                    .formations
                    .boss_formations
                    .iter()
                    .find(|f| f.event_battle_index == Some(index))
                    .ok_or_else(|| format!("scene requested unknown boss event battle {index}"))?,
                Some(index),
            ),
        };
        let party = runtime
            .battle_party()
            .into_iter()
            .enumerate()
            .map(|(index, member)| PartyPlacement {
                fighter_id: index as u8 + 1,
                character: member.character,
                name: member.name,
                hp: member.stats.curr_hp,
                tp: member.stats.curr_tp,
            })
            .collect();
        let enemies = formation
            .enemies
            .iter()
            .map(|enemy| {
                let name = files
                    .enemies
                    .enemies
                    .iter()
                    .find(|record| record.id == enemy.enemy_id)
                    .map(|record| record.label().to_owned())
                    .unwrap_or_else(|| format!("Enemy {}", enemy.enemy_id));
                EnemyPlacement {
                    fighter_id: 5 + enemy.slot,
                    enemy_id: enemy.enemy_id,
                    position: enemy.position,
                    name,
                }
            })
            .collect();
        Ok(Self {
            map_id: runtime.map_id().0,
            background: runtime.battle_background(event_battle),
            vehicle_index: runtime.vehicle_index(),
            enemy_animation_phase_ticks: 0,
            party,
            enemies,
        })
    }
}

#[derive(Default)]
pub struct PartyPlacement {
    pub fighter_id: u8,
    pub character: u8,
    pub name: String,
    pub hp: u16,
    pub tp: u16,
}

pub struct EnemyPlacement {
    pub fighter_id: u8,
    pub enemy_id: u16,
    pub position: u8,
    pub name: String,
}

/// Elapsed overlay-clock ticks that align the command-idle debug fixture with
/// the frame-25000 VDP receipt at the tick-200 screenshot. The captured
/// viewport texture always shows the previous render, so the pin accounts
/// for the one update the screenshot never sees: phase 20 plus the 170
/// rendered advances lands every piece on the receipt tuple (2,2,1) —
/// verified against the decoded plane/VRAM cells (piece0 frame 2 matches
/// the receipt 16x16 with zero RGB mismatches). Normal formations use
/// phase zero and therefore retain their ordinary first-frame behavior.
pub const ORACLE_ENEMY_PHASE_TICKS: usize = 20;

/// Tape 07 RAM receipt at frame 25000 (`0x41F0`) carries two Zoran Bults at
/// positions `$0E` and `$1A`. Their generated art record has half-width 3,
/// producing the decoded six-cell body runs at columns 11 and 23.
const ORACLE_ENEMY_POSITIONS: [u8; 2] = [0x0E, 0x1A];

/// The existing tape 07 command-idle shot. This is a fixed presentation
/// fixture, without a running encounter. The session, if supplied, looks
/// up the field's battle backdrop for the complete stage.
#[must_use]
pub fn command_idle_fixture(runtime: Option<&Runtime>) -> (BattleSetup, BattleView) {
    let setup = BattleSetup {
        map_id: 0x17,
        background: runtime.and_then(|runtime| runtime.battle_background_on(Some(0), 0x17)),
        vehicle_index: None,
        enemy_animation_phase_ticks: ORACLE_ENEMY_PHASE_TICKS,
        party: vec![
            PartyPlacement {
                // Tape 07's party is ordered Chaz/Alys/Hahn in the
                // status strip, but the retail fighter slots are the
                // independent center-out layout: Alys is slot 1 at the
                // center, Chaz slot 2 at the left, Hahn slot 3 at the
                // right.  Keep the character ids attached to those
                // receipt-backed slots rather than the status order.
                fighter_id: 2,
                character: 0,
                name: "Chaz".into(),
                hp: 25,
                tp: 10,
            },
            PartyPlacement {
                fighter_id: 1,
                character: 1,
                name: "Alys".into(),
                hp: 53,
                tp: 40,
            },
            PartyPlacement {
                fighter_id: 3,
                character: 2,
                name: "Hahn".into(),
                hp: 21,
                tp: 25,
            },
        ],
        enemies: vec![
            EnemyPlacement {
                fighter_id: 6,
                enemy_id: 10,
                position: ORACLE_ENEMY_POSITIONS[0],
                name: "ZORAN BULT".into(),
            },
            EnemyPlacement {
                fighter_id: 7,
                enemy_id: 10,
                position: ORACLE_ENEMY_POSITIONS[1],
                name: "ZORAN BULT".into(),
            },
        ],
    };
    let view = setup.command_idle_view();
    (setup, view)
}
