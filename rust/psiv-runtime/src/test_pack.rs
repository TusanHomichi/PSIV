//! Cached retail-pack loaders and shared runtime fixture builder for unit tests.

pub(crate) mod recording;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use psiv_core::battle::FighterId;
use psiv_core::{
    Cell, CharId, Direction, GameState, PARTY_SLOTS, RetailLocation, RetailSave, StepFrames,
};
use psiv_data::{BattleFiles, DialogueSet, GameData};

use crate::Runtime;

static GAME_DATA: OnceLock<GameData> = OnceLock::new();
static BATTLE_FILES: OnceLock<BattleFiles> = OnceLock::new();
static DIALOGUE_SET: OnceLock<Arc<DialogueSet>> = OnceLock::new();

pub(crate) fn dir() -> PathBuf {
    psiv_testkit::runtime_pack_dir()
}

pub(crate) fn path(marker: &str) -> Option<PathBuf> {
    psiv_testkit::runtime_pack(marker)
}

pub(crate) fn game_data() -> GameData {
    GAME_DATA
        .get_or_init(|| GameData::load(&dir()).expect("pack loads"))
        .clone()
}

pub(crate) fn try_game_data(marker: &str) -> Option<GameData> {
    path(marker)?;
    Some(game_data())
}

pub(crate) fn battle_files() -> &'static BattleFiles {
    BATTLE_FILES.get_or_init(|| BattleFiles::load(&dir()).expect("battle files load"))
}

pub(crate) fn try_battle_files(marker: &str) -> Option<&'static BattleFiles> {
    path(marker)?;
    Some(battle_files())
}

pub(crate) fn try_both(marker: &str) -> Option<(GameData, &'static BattleFiles)> {
    path(marker)?;
    Some((game_data(), battle_files()))
}

pub(crate) fn try_dialogue_set() -> Option<Arc<DialogueSet>> {
    let dir = path("dialogue/trees.json")?;
    Some(Arc::clone(DIALOGUE_SET.get_or_init(|| {
        Arc::new(DialogueSet::load(&dir).expect("the dialogue pack loads"))
    })))
}

pub(crate) fn fighter_id(n: u8) -> FighterId {
    FighterId::new(n).expect("valid fighter id")
}

pub(crate) struct RuntimeFixture {
    boot_new_game: bool,
    boot_map: u16,
    boot_cell: Cell,
    boot_dir: Direction,
    party: Option<[Option<CharId>; PARTY_SLOTS]>,
    location: RetailLocation,
}

impl RuntimeFixture {
    pub(crate) fn new(map: u16) -> Self {
        Self {
            boot_new_game: false,
            boot_map: 0x13,
            boot_cell: Cell::new(48, 19),
            boot_dir: Direction::Down,
            party: None,
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0,
                map_index: map,
                char_x: 0x1E0,
                char_y: 0x120,
            },
        }
    }

    pub(crate) fn from_new_game(map: u16) -> Self {
        Self {
            boot_new_game: true,
            ..Self::new(map)
        }
    }

    pub(crate) fn boot_at(mut self, map: u16, cell: Cell, dir: Direction) -> Self {
        self.boot_new_game = false;
        self.boot_map = map;
        self.boot_cell = cell;
        self.boot_dir = dir;
        self
    }

    pub(crate) fn party(mut self, party: [Option<CharId>; PARTY_SLOTS]) -> Self {
        self.party = Some(party);
        self
    }

    pub(crate) fn pos_px(mut self, char_x: u16, char_y: u16) -> Self {
        self.location.char_x = char_x;
        self.location.char_y = char_y;
        self
    }

    pub(crate) fn map_index_2(mut self, map_index_2: u16) -> Self {
        self.location.map_index_2 = map_index_2;
        self
    }

    pub(crate) fn build_with(self, edit: impl FnOnce(&mut GameState)) -> Runtime {
        let data = game_data();
        let files = battle_files();
        let mut initial = if self.boot_new_game {
            Runtime::new_game(data.clone(), StepFrames::default()).expect("new game starts")
        } else {
            Runtime::new(
                data.clone(),
                self.boot_map,
                self.boot_cell,
                self.boot_dir,
                StepFrames::default(),
            )
            .expect("boot map starts")
        };
        initial.enable_battles(files).expect("battles enable");
        let mut game = GameState::from_snapshot(&initial.game().snapshot());
        if let Some(party) = self.party {
            game.set_party(party);
        }
        edit(&mut game);
        let mut runtime = Runtime::from_save(
            data,
            RetailSave {
                snapshot: game.snapshot(),
                location: self.location,
            },
            StepFrames::default(),
        )
        .expect("fixture runtime starts");
        runtime.enable_battles(files).expect("battles enable");
        runtime
    }
}
